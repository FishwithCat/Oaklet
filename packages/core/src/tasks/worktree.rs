//! Git operations for a task that already has a checkout.

use std::collections::HashSet;
use std::path::Path;

use serde::Serialize;
use tauri::{AppHandle, State, WebviewWindow};

use super::emit_changed;
use crate::app::windows::workspace_for_window;
use crate::store::{Store, TaskStatus};
use crate::workspace::{git, worktrees};
use crate::{AppState, SharedState};

fn completed_task_branch(store: &Store, workspace: &Path, task_id: &str) -> Result<String, String> {
    let task = store
        .task(&workspace.to_string_lossy(), task_id)?
        .ok_or("Task not found in this workspace.")?;
    if task.status != TaskStatus::Done {
        return Err("Complete the task before merging it.".into());
    }
    task.branch
        .ok_or_else(|| "This task has no local branch.".into())
}

#[tauri::command]
pub(crate) async fn task_merge_targets(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<git::MergeTargets, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let source = completed_task_branch(state.chat.store(), &workspace, &task_id)?;
    tauri::async_runtime::spawn_blocking(move || git::merge_targets(&workspace, &source))
        .await
        .map_err(|error| format!("Could not load merge targets: {error}"))?
}

#[tauri::command]
pub(crate) async fn task_merge(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
    target_branch: String,
    project_has_unsaved_files: bool,
) -> Result<worktrees::TaskMerge, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let _operation = state.task_operations.lock(&task_id).await;
    let _mutation = worktrees::MUTATION.lock().await;
    let source = completed_task_branch(state.chat.store(), &workspace, &task_id)?;
    let project_block = if project_has_unsaved_files {
        Some("Save or close the edited file before merging into the checked-out branch.")
    } else if state.chat.window_busy(window.label()) {
        Some("Stop the running chat before merging into the checked-out branch.")
    } else {
        None
    };
    worktrees::merge_task_branch(
        &workspace,
        &source,
        &target_branch,
        &state.next_id(),
        project_block,
    )
    .await
}

/// Remove an idle task together with its worktree, local branch, and cards.
#[tauri::command]
pub async fn task_remove(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
    force: bool,
) -> Result<(), String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    remove_task_data(state.inner(), &workspace, &task_id, force).await?;
    emit_changed(&app, window.label(), &task_id);
    Ok(())
}

/// Delete the durable parts of a task after its checkout and branch are gone.
pub(super) async fn remove_task_data(
    state: &AppState,
    workspace: &str,
    task_id: &str,
    force: bool,
) -> Result<(), String> {
    let _operation = state.task_operations.lock(task_id).await;
    let store = state.chat.store();
    let task = store
        .task(workspace, task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    if task.status == TaskStatus::Running {
        return Err("Stop the task before removing it.".into());
    }
    let card_sessions: Vec<String> = task
        .steps
        .iter()
        .filter_map(|step| step.session_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if card_sessions
        .iter()
        .any(|session_id| state.chat.has_live_run(session_id))
    {
        return Err("This task is still running. Stop it before removing it.".into());
    }
    if task.worktree_path.is_some()
        || task
            .branch
            .as_deref()
            .is_some_and(|branch| !branch.trim().is_empty())
    {
        worktrees::remove_task_worktree(
            store,
            Path::new(workspace),
            task.worktree_path.as_deref().map(Path::new),
            task.branch.as_deref(),
            task_id,
            &card_sessions,
            force,
        )
        .await?;
    }
    store.remove_task(workspace, task_id)
}

/// The patch one finished card committed, for the Queue card view.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStepDiff {
    pub patch: String,
    pub truncated: bool,
}

#[tauri::command]
pub async fn task_step_diff(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
    step: u64,
) -> Result<TaskStepDiff, String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    let store = state.chat.store().clone();
    let Some((path, sha)) = task_step_commit(&store, &workspace, &task_id, step)? else {
        return Ok(TaskStepDiff::default());
    };
    let diff = tauri::async_runtime::spawn_blocking(move || {
        crate::workspace::git::diff_commit(Path::new(&path), &sha)
    })
    .await
    .map_err(|error| format!("Could not read the card diff: {error}"))??;
    Ok(TaskStepDiff {
        patch: diff.patch,
        truncated: diff.truncated,
    })
}

/// Resolve the worktree and commit that one card's diff should come from.
fn task_step_commit(
    store: &Store,
    workspace: &str,
    task_id: &str,
    step: u64,
) -> Result<Option<(String, String)>, String> {
    let task = store
        .task(workspace, task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    let card = task
        .steps
        .iter()
        .find(|card| card.number == step)
        .ok_or_else(|| format!("Step {step} is not part of this task."))?;
    let Some(sha) = card.commit_sha.clone() else {
        return Ok(None);
    };
    let path = task
        .worktree_path
        .clone()
        .ok_or_else(|| "This task has no worktree to read the diff from.".to_string())?;
    Ok(Some((path, sha)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::config::AppConfig;
    use crate::store::NewTask;

    use crate::tasks::test_support::{initialized_repository, two_card_plan};
    use crate::tools::test_support::temp_root;

    #[test]
    fn card_diff_resolves_only_committed_steps() {
        let root = temp_root("task-card-diff");
        initialized_repository(&root);
        let workspace = root.to_string_lossy().into_owned();
        let store = crate::store::Store::in_memory().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace, &task.id, 2).unwrap();
        store
            .attach_task_worktree(&task.id, &workspace, Some("main"), 3)
            .unwrap();
        store.claim_step(&task.id, 1, 4).unwrap();
        std::fs::write(root.join("card.txt"), "card\n").unwrap();
        let sha = crate::workspace::git::commit_all(&root, "Card")
            .unwrap()
            .unwrap();
        store
            .finish_task_step(&task.id, 1, Some(&sha), None, "Added the card.", 5)
            .unwrap();

        assert_eq!(
            task_step_commit(&store, &workspace, &task.id, 1).unwrap(),
            Some((workspace.clone(), sha))
        );
        assert_eq!(
            task_step_commit(&store, &workspace, &task.id, 2).unwrap(),
            None
        );
        assert!(task_step_commit(&store, &workspace, "missing", 1).is_err());
        assert!(task_step_commit(&store, &workspace, &task.id, 9).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn refuses_to_remove_a_running_task() {
        let (state, store, root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = root.to_string_lossy().into_owned();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace, &task.id, 2).unwrap();

        let error = remove_task_data(&state, &workspace, &task.id, false)
            .await
            .unwrap_err();
        assert!(error.contains("Stop the task"), "{error}");
        assert!(store.task(&workspace, &task.id).unwrap().is_some());

        drop(store);
        drop(state);
        std::fs::remove_dir_all(root).ok();
    }
}
