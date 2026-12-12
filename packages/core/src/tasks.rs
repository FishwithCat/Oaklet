//! Task queue commands, per-task locking, and shared task helpers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use serde_json::json;
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::SharedState;
use crate::app::windows::workspace_for_window;
use crate::store::{TaskStatus, TaskStepStatus, TaskStepView, TaskView};
use crate::workspace::git;

mod card_input;
pub(crate) mod execution;
pub(crate) mod push;
pub(crate) mod worktree;

#[cfg(test)]
mod test_support;

pub(crate) use card_input::{CARD_FINISHED, guard_card_command, guard_card_send};
pub(crate) use execution::advance_card;
pub(crate) use push::task_command_note;

/// Serialize execution, merging, and deletion of the same task.
#[derive(Default)]
pub(crate) struct TaskOperations(Mutex<HashMap<String, Weak<AsyncMutex<()>>>>);

impl TaskOperations {
    async fn lock(&self, task_id: &str) -> OwnedMutexGuard<()> {
        let operation = {
            let mut operations = self.0.lock().unwrap_or_else(|error| error.into_inner());
            operations.retain(|_, operation| operation.strong_count() > 0);
            operations
                .get(task_id)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| {
                    let operation = Arc::new(AsyncMutex::new(()));
                    operations.insert(task_id.to_owned(), Arc::downgrade(&operation));
                    operation
                })
        };
        operation.lock_owned().await
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut truncated = text
        .chars()
        .take(limit.saturating_sub(1))
        .collect::<String>();
    truncated.push('…');
    truncated
}

/// Every task in the current project workspace.
#[tauri::command]
pub async fn task_list(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: Option<String>,
) -> Result<Vec<TaskView>, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let store = state.chat.store().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut tasks = match task_id {
            Some(id) => store
                .task(&workspace.to_string_lossy(), &id)?
                .into_iter()
                .collect(),
            None => store.list_tasks(&workspace.to_string_lossy())?,
        };
        let sources: Vec<String> = tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Done)
            .filter_map(|task| task.branch.clone())
            .collect();
        let merged = git::merged_branches(&workspace, &sources);
        for task in &mut tasks {
            if task.status != TaskStatus::Done {
                continue;
            }
            if let Some(branch) = &task.branch {
                task.merged_into = merged.get(branch).cloned().unwrap_or_default();
            }
        }
        Ok(tasks)
    })
    .await
    .map_err(|error| format!("Could not list tasks: {error}"))?
}

/// Crossing a card boundary requires a verified clean checkout.
pub(crate) fn check_card_boundary(path: Option<&str>) -> Result<(), String> {
    let path = path.ok_or("The task worktree is unavailable.")?;
    let status = git::status_porcelain(std::path::Path::new(path))
        .map_err(|error| format!("Cannot verify the task worktree: {error}"))?;
    if !status.is_empty() {
        return Err("Uncommitted changes remain after the card commit.".into());
    }
    Ok(())
}

pub(crate) fn first_unfinished(task: &TaskView) -> Option<&TaskStepView> {
    task.steps
        .iter()
        .find(|step| step.status != TaskStepStatus::Done)
}

/// Tell one window that a task row or its step board changed.
pub(crate) fn emit_changed(app: &AppHandle, window: &str, task_id: &str) {
    let _ = app.emit_to(window, "queue://changed", json!({ "taskId": task_id }));
}
