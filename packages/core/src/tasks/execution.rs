//! Start, advance, and stop queued task cards.

use std::path::Path;

use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, State, WebviewWindow};
use tokio::sync::OwnedMutexGuard;

use super::{emit_changed, first_unfinished};
use crate::app::windows::workspace_for_window;
use crate::store::{NewUserTurn, TaskStatus, TaskStepStatus, TaskStepView, TaskView};
use crate::workspace::worktrees::{self, Checkout, WorktreeRequest};
use crate::{AppState, SharedState};

mod brief;

use brief::card_brief;

/// Result of starting a queued task: the refreshed task and its card session.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskExecution {
    task: TaskView,
    session_id: Option<String>,
}

/// Start or continue a queued task in an isolated worktree.
#[tauri::command]
pub async fn task_execute(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<TaskExecution, String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    execute_task(&app, state.inner(), window.label(), &workspace, &task_id).await
}

async fn execute_task(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    workspace: &str,
    task_id: &str,
) -> Result<TaskExecution, String> {
    let (previous, _operation) = claim_task_for_execution(state, workspace, task_id).await?;
    let result = start_next_card(app, state, window, task_id, previous, None)
        .await
        .and_then(|started| {
            started.ok_or_else(|| "This task was stopped before the card started.".into())
        });
    emit_changed(app, window, task_id);
    result
}

async fn claim_task_for_execution(
    state: &AppState,
    workspace: &str,
    task_id: &str,
) -> Result<(TaskStatus, OwnedMutexGuard<()>), String> {
    let operation = state.task_operations.lock(task_id).await;
    let store = state.chat.store();
    let task = store
        .task(workspace, task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    if !matches!(task.status, TaskStatus::Ready | TaskStatus::Paused) {
        return Err("Only ready or paused tasks can be executed.".into());
    }
    if task
        .steps
        .iter()
        .filter_map(|step| step.session_id.as_deref())
        .any(|session_id| state.chat.has_live_run(session_id))
    {
        return Err("The previous card run is still finishing. Try Continue again shortly.".into());
    }
    // A retry can keep the failed card's own edits. Never carry completed
    // work into a new card, or finalize a dirty last card.
    if task.status == TaskStatus::Paused
        && first_unfinished(&task).is_none_or(|step| step.status == TaskStepStatus::Pending)
        && task
            .steps
            .iter()
            .any(|step| step.status == TaskStepStatus::Done)
    {
        let path = task
            .worktree_path
            .ok_or("The task worktree is unavailable.")?;
        worktrees::validate_task_checkout(
            Path::new(workspace),
            Path::new(&path),
            task.branch.as_deref(),
        )
        .await?;
        tauri::async_runtime::spawn_blocking(move || super::check_card_boundary(Some(&path)))
            .await
            .map_err(|error| error.to_string())??;
    }
    store.claim_task(workspace, task_id, crate::store::now_ms())?;
    Ok((task.status, operation))
}

pub(crate) async fn advance_card(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    task_id: &str,
    next: u64,
    attempt: u32,
) -> Result<(), String> {
    let _operation = state.task_operations.lock(task_id).await;
    start_next_card(
        app,
        state,
        window,
        task_id,
        TaskStatus::Running,
        Some((next, attempt)),
    )
    .await?;
    Ok(())
}

/// Start the first unfinished card of a running task.
///
/// `previous` is the state the task was claimed from, so a failure before the
/// worktree exists can restore it instead of leaving a paused task that never
/// started.
async fn start_next_card(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    task_id: &str,
    previous: TaskStatus,
    expected: Option<(u64, u32)>,
) -> Result<Option<TaskExecution>, String> {
    let store = state.chat.store();
    let Some(task) = store.task_by_id(task_id)? else {
        return Ok(None);
    };
    let next = first_unfinished(&task);
    if task.status != TaskStatus::Running {
        return Ok(None);
    }
    if expected.is_some() && next.map(|step| (step.number, step.attempt)) != expected {
        return Ok(None);
    }
    let Some(number) = next.map(|step| step.number) else {
        store.settle_task(task_id, TaskStatus::Done, None, crate::store::now_ms())?;
        let task = store.task_by_id(task_id)?.ok_or("Task not found.")?;
        return Ok(Some(TaskExecution {
            task,
            session_id: None,
        }));
    };
    match store.claim_step(task_id, number, crate::store::now_ms())? {
        crate::store::StepClaim::Started(_) => {}
        crate::store::StepClaim::AlreadyRunning(running) => {
            let task = store
                .task_by_id(task_id)?
                .ok_or_else(|| "This task no longer exists.".to_string())?;
            let session_id = task
                .steps
                .iter()
                .find(|step| step.number == running)
                .and_then(|step| step.session_id.clone());
            return match session_id {
                Some(session_id) => Ok(Some(TaskExecution {
                    task,
                    session_id: Some(session_id),
                })),
                None => {
                    Err("Another card is already starting. Wait for it to attach a session.".into())
                }
            };
        }
        crate::store::StepClaim::NotRunning => return Ok(None),
    }

    let task = store
        .task_by_id(task_id)?
        .ok_or_else(|| "This task no longer exists.".to_string())?;
    let step = task
        .steps
        .iter()
        .find(|step| step.number == number)
        .cloned()
        .ok_or_else(|| format!("Step {number} is not part of this task."))?;
    let workspace = store
        .task_workspace(task_id)?
        .ok_or_else(|| "This task no longer exists.".to_string())?;
    match start_card(app, state, window, &task, &step, &workspace).await {
        Ok(execution) => Ok(Some(execution)),
        Err(error) => {
            pause_failed_advance(store, task_id, number, previous, &error);
            emit_changed(app, window, task_id);
            Err(error)
        }
    }
}

async fn start_card(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    task: &TaskView,
    step: &TaskStepView,
    workspace: &str,
) -> Result<TaskExecution, String> {
    let store = state.chat.store();
    let (entry, created) = ensure_task_worktree(state, workspace, task).await?;
    let (session_id, directory, resume) =
        ensure_card_session(state, workspace, task, step, &entry, created).await?;
    let task = store
        .task_by_id(&task.id)?
        .ok_or_else(|| "This task no longer exists.".to_string())?;
    let step = task
        .steps
        .iter()
        .find(|candidate| candidate.number == step.number)
        .cloned()
        .ok_or_else(|| "The card disappeared before it could start.".to_string())?;
    if task.status != TaskStatus::Running || step.status != TaskStepStatus::Running {
        return Err("This task was stopped before the card started.".into());
    }
    let mut config = state
        .config
        .lock()
        .map_err(|_| "Agent state is unavailable.".to_string())?
        .clone();
    config.workspace = directory;
    let title = format!(
        "{} · {:02}/{:02} {}",
        task.title,
        step.number,
        task.steps.len(),
        step.title
    );
    let turn = NewUserTurn {
        message: json!({
            "role": "user",
            "content": card_brief(&task, &step, resume, &entry).await,
        }),
        display: Some(json!({
            "text": format!("Execute card {:02}: {}", step.number, step.title),
        })),
        title: (!resume).then_some(title),
    };
    let (cancel_handle, cancel) = crate::tools::CancelHandle::new();
    crate::chat::start_task_run(
        app,
        state,
        window,
        &session_id,
        config,
        turn,
        &task.id,
        step.number,
        None,
        cancel,
        cancel_handle,
    )?;
    Ok(TaskExecution {
        task,
        session_id: Some(session_id),
    })
}

/// Reuse the task's one worktree, or create and attach it on first execution.
async fn ensure_task_worktree(
    state: &SharedState,
    workspace: &str,
    task: &TaskView,
) -> Result<(Checkout, bool), String> {
    let store = state.chat.store();
    if let Some(path) = task.worktree_path.as_deref() {
        let attached = task
            .steps
            .iter()
            .filter_map(|step| step.session_id.as_deref())
            .find_map(|session_id| {
                store.worktree(session_id).ok().and_then(|checkout| {
                    checkout.active.into_iter().find(|entry| entry.path == path)
                })
            });
        let entry = match attached {
            Some(entry) => entry,
            None => {
                worktrees::checkout_at(
                    Path::new(workspace),
                    Path::new(path),
                    task.branch.as_deref(),
                )
                .await?
            }
        };
        worktrees::validate(&entry)
            .await
            .map_err(|error| format!("The task worktree is unavailable: {error}"))?;
        worktrees::validate_task_checkout(
            Path::new(workspace),
            Path::new(path),
            task.branch.as_deref(),
        )
        .await?;
        return Ok((entry, false));
    }

    let id = state.next_id();
    let generated = crate::chat::worktree::generated_name(state, &id);
    let (_handle, cancel) = crate::tools::CancelHandle::new();
    let entry = {
        let _mutation = worktrees::MUTATION.lock().await;
        worktrees::create(
            Path::new(workspace),
            WorktreeRequest::default(),
            &generated,
            &cancel,
            |_| {},
        )
        .await?
    };
    store.attach_task_worktree(
        &task.id,
        &entry.path,
        entry.branch.as_deref(),
        crate::store::now_ms(),
    )?;
    Ok((entry, true))
}

/// Lazily create the hidden chat for one card, or reuse its existing chat.
async fn ensure_card_session(
    state: &SharedState,
    workspace: &str,
    task: &TaskView,
    step: &TaskStepView,
    entry: &Checkout,
    created: bool,
) -> Result<(String, String, bool), String> {
    let store = state.chat.store();
    if let Some(session_id) = step.session_id.as_deref() {
        let checkout = store.worktree(session_id)?;
        if checkout.archived {
            return Err("This card's session is archived and cannot be continued.".into());
        }
        if checkout.restoring {
            return Err("This card's worktree has an incomplete restoration.".into());
        }
        let active = checkout
            .active
            .last()
            .filter(|active| active.path == entry.path)
            .ok_or_else(|| {
                "This card's session is attached to a different worktree.".to_string()
            })?;
        worktrees::validate(active).await?;
        return Ok((session_id.to_string(), entry.path.clone(), true));
    }

    let session_id = state.next_id();
    store.create_task_card_session(&session_id, workspace, crate::store::now_ms())?;
    let mut checkout = store.worktree(&session_id)?;
    // A worktree created by an earlier attempt may not have a card session
    // yet. The first session to attach it owns the `created` marker.
    let created = created || !task.steps.iter().any(|step| step.session_id.is_some());
    crate::chat::worktree::save_entry(store, &session_id, &mut checkout, entry.clone(), created)?;
    store.set_step_session(&task.id, step.number, &session_id)?;
    Ok((session_id, entry.path.clone(), false))
}

/// Fail the claimed card and settle the task without ever leaving it running.
fn pause_failed_advance(
    store: &crate::store::Store,
    task_id: &str,
    step: u64,
    previous: TaskStatus,
    error: &str,
) {
    let now = crate::store::now_ms();
    let current = match store.task_by_id(task_id) {
        Ok(Some(task)) if task.status == TaskStatus::Running => task,
        _ => return,
    };
    if let Err(failure) = store.fail_task_step(task_id, step, Some(error), now) {
        crate::shared::log::key(format_args!(
            "[oaklet] could not fail task {task_id} step {step}: {failure}"
        ));
    }
    let result = if current.worktree_path.is_some() {
        store.settle_task(task_id, TaskStatus::Paused, Some(error), now)
    } else {
        store.restore_task(task_id, previous, Some(error), now)
    };
    if let Err(failure) = result {
        crate::shared::log::key(format_args!(
            "[oaklet] could not settle task {task_id} after a card failed to start: {failure}"
        ));
    }
}

/// Stop a running task, including when it is between card runs.
#[tauri::command]
pub fn task_stop(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<TaskView, String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    let task = crate::chat::stop_task_now(state.inner(), window.label(), &workspace, &task_id)?;
    emit_changed(&app, window.label(), &task_id);
    Ok(task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::config::AppConfig;
    use crate::store::{NewTask, SessionKind};

    use crate::tasks::test_support::{branch_present, initialized_repository, two_card_plan};
    use crate::tasks::worktree::remove_task_data;
    use crate::tools::test_support::temp_root;

    #[tokio::test]
    async fn execution_reuses_the_worktree_and_card_session_after_a_pause() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = temp_root("task-execution-reuse");
        initialized_repository(&workspace);
        let workspace_string = workspace.to_string_lossy().into_owned();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace_string.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 10).unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        assert_eq!(
            store.claim_step(&task.id, 1, 11).unwrap(),
            crate::store::StepClaim::Started(1)
        );
        let (entry, created) = ensure_task_worktree(&state, &workspace_string, &claimed)
            .await
            .unwrap();
        assert!(created);
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (session_id, path, resume) = ensure_card_session(
            &state,
            &workspace_string,
            &claimed,
            &claimed.steps[0],
            &entry,
            created,
        )
        .await
        .unwrap();
        assert!(!resume);
        assert!(Path::new(&path).is_dir(), "the task worktree was created");
        let attached = store.task_by_id(&task.id).unwrap().unwrap();
        assert_eq!(
            attached.steps[0].session_id.as_deref(),
            Some(session_id.as_str())
        );
        assert_eq!(attached.worktree_path.as_deref(), Some(path.as_str()));
        assert!(attached.branch.is_some());
        let checkout = store.worktree(&session_id).unwrap();
        assert_eq!(
            checkout.active.last().map(|entry| entry.path.as_str()),
            Some(path.as_str())
        );
        assert_eq!(checkout.created.len(), 1);

        store
            .fail_task_step(&task.id, 1, Some("Tests failed"), 15)
            .unwrap();
        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 20)
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 30).unwrap();
        assert_eq!(
            store.claim_step(&task.id, 1, 31).unwrap(),
            crate::store::StepClaim::Started(2)
        );
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (entry, created) = ensure_task_worktree(&state, &workspace_string, &claimed)
            .await
            .unwrap();
        assert!(!created);
        let (resumed_session, resumed_path, resume) = ensure_card_session(
            &state,
            &workspace_string,
            &claimed,
            &claimed.steps[0],
            &entry,
            created,
        )
        .await
        .unwrap();
        assert!(resume);
        assert_eq!(resumed_session, session_id);
        assert_eq!(resumed_path, path);
        assert_eq!(claimed.steps[0].attempt, 2);
        let checkout = store.worktree(&session_id).unwrap();
        assert_eq!(checkout.created.len(), 1, "no second worktree was created");
        assert_eq!(checkout.active.len(), 1);

        drop(store);
        drop(state);
        std::fs::remove_dir_all(workspace).ok();
        std::fs::remove_dir_all(state_root).ok();
    }

    #[tokio::test]
    async fn two_cards_share_the_worktree_but_get_different_sessions() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = temp_root("task-two-cards");
        initialized_repository(&workspace);
        let workspace_string = workspace.to_string_lossy().into_owned();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace_string.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 10).unwrap();
        store.claim_step(&task.id, 1, 11).unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        let (first_entry, created) = ensure_task_worktree(&state, &workspace_string, &task_view)
            .await
            .unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        let (first_session, first_path, _) = ensure_card_session(
            &state,
            &workspace_string,
            &task_view,
            &task_view.steps[0],
            &first_entry,
            created,
        )
        .await
        .unwrap();
        store
            .finish_task_step(&task.id, 1, None, None, "first done", 12)
            .unwrap();

        store.claim_step(&task.id, 2, 13).unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        assert_eq!(task_view.current_step, Some(2));
        let (second_entry, created) = ensure_task_worktree(&state, &workspace_string, &task_view)
            .await
            .unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        let (second_session, second_path, _) = ensure_card_session(
            &state,
            &workspace_string,
            &task_view,
            &task_view.steps[1],
            &second_entry,
            created,
        )
        .await
        .unwrap();
        assert_eq!(first_path, second_path);
        assert_ne!(first_session, second_session);
        assert!(!created, "the second card must not create a worktree");
        let second_checkout = store.worktree(&second_session).unwrap();
        assert!(second_checkout.created.is_empty());
        assert_eq!(second_checkout.active.len(), 1);

        drop(store);
        drop(state);
        std::fs::remove_dir_all(workspace).ok();
        std::fs::remove_dir_all(state_root).ok();
    }

    #[test]
    fn stopping_an_idle_task_settles_it_without_a_live_run() {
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
        store.claim_step(&task.id, 1, 3).unwrap();
        store
            .finish_task_step(&task.id, 1, None, None, "first done", 4)
            .unwrap();
        store.claim_step(&task.id, 2, 5).unwrap();
        store
            .attach_task_worktree(&task.id, &workspace, Some("oaklet-task"), 6)
            .unwrap();
        let stopped = crate::chat::stop_task_now(&state, "main", &workspace, &task.id).unwrap();
        assert_eq!(stopped.status, TaskStatus::Paused);
        assert_eq!(stopped.error.as_deref(), Some("Stopped."));
        assert_eq!(stopped.steps[0].status, TaskStepStatus::Done);
        assert_eq!(stopped.steps[1].status, TaskStepStatus::Failed);
        assert_eq!(stopped.steps[1].note.as_deref(), Some("Stopped."));

        drop(store);
        drop(state);
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn removing_a_task_deletes_its_cards_worktree_and_branch() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = temp_root("task-remove");
        initialized_repository(&workspace);
        let workspace_string = workspace.to_string_lossy().into_owned();
        store
            .create_session("source", &workspace_string, 1)
            .unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace_string.clone(),
                source_session_id: Some("source".into()),
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 2,
            })
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 3).unwrap();
        store.claim_step(&task.id, 1, 3).unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (entry, created) = ensure_task_worktree(&state, &workspace_string, &claimed)
            .await
            .unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (card, path, _) = ensure_card_session(
            &state,
            &workspace_string,
            &claimed,
            &claimed.steps[0],
            &entry,
            created,
        )
        .await
        .unwrap();
        store
            .finish_task_step(&task.id, 1, None, None, "The first card is done.", 4)
            .unwrap();
        store
            .settle_task(&task.id, TaskStatus::Done, None, 5)
            .unwrap();
        let branch = entry.branch.clone().unwrap();
        assert!(branch_present(&workspace, &branch));
        assert_eq!(path, entry.path);

        remove_task_data(&state, &workspace_string, &task.id, false)
            .await
            .unwrap();

        assert!(store.task(&workspace_string, &task.id).unwrap().is_none());
        assert!(store.session_kind(&card).unwrap().is_none());
        assert_eq!(
            store.session_kind("source").unwrap(),
            Some(SessionKind::Chat)
        );
        assert!(!Path::new(&entry.path).exists());
        assert!(!branch_present(&workspace, &branch));

        let error = remove_task_data(&state, &workspace_string, &task.id, false)
            .await
            .unwrap_err();
        assert!(error.contains("not found"), "{error}");

        drop(store);
        drop(state);
        std::fs::remove_dir_all(workspace).ok();
        std::fs::remove_dir_all(state_root).ok();
    }

    #[tokio::test]
    async fn continue_checks_leftovers_even_after_the_final_card() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let root = temp_root("task-resume-dirty");
        initialized_repository(&root);
        let workspace = root.to_str().unwrap();
        let mut plan = two_card_plan();
        plan.steps.truncate(1);
        store
            .create_task(NewTask {
                id: "t".into(),
                workspace: workspace.into(),
                source_session_id: None,
                title: "Task".into(),
                plan,
                created_at: 1,
            })
            .unwrap();
        store.claim_task(workspace, "t", 2).unwrap();
        store
            .attach_task_worktree("t", workspace, Some("main"), 3)
            .unwrap();
        store.claim_step("t", 1, 4).unwrap();
        store
            .finish_task_step("t", 1, None, None, "done", 5)
            .unwrap();
        store.settle_task("t", TaskStatus::Paused, None, 6).unwrap();
        let leftover = root.join("extra");
        std::fs::write(&leftover, "changed").unwrap();
        assert!(
            claim_task_for_execution(&state, workspace, "t")
                .await
                .is_err()
        );
        assert_eq!(
            store.task_by_id("t").unwrap().unwrap().status,
            TaskStatus::Paused
        );
        std::fs::remove_file(leftover).unwrap();
        claim_task_for_execution(&state, workspace, "t")
            .await
            .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(super::super::check_card_boundary(Some(workspace)).is_err());
        std::fs::remove_dir_all(state_root).ok();
    }

    #[tokio::test]
    async fn continuing_cannot_claim_a_task_while_its_worktree_is_being_removed() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let root = temp_root("task-remove-vs-continue");
        initialized_repository(&root);
        let workspace = root.to_str().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.into(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(workspace, &task.id, 2).unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (entry, _) = ensure_task_worktree(&state, workspace, &claimed)
            .await
            .unwrap();
        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 3)
            .unwrap();

        let (_, execution) = claim_task_for_execution(&state, workspace, &task.id)
            .await
            .unwrap();
        let mut removal = std::pin::pin!(remove_task_data(&state, workspace, &task.id, false));
        assert!(futures_util::poll!(&mut removal).is_pending());
        drop(execution);
        assert!(removal.await.unwrap_err().contains("Stop the task"));
        assert!(Path::new(&entry.path).exists());
        assert!(branch_present(&root, entry.branch.as_deref().unwrap()));
        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 4)
            .unwrap();

        let mut removal = std::pin::pin!(remove_task_data(&state, workspace, &task.id, false));
        // Suspend Remove after it has checked the task, before its Git subprocess returns.
        assert!(futures_util::poll!(&mut removal).is_pending());
        let (removed, continued) = tokio::join!(removal, async {
            claim_task_for_execution(&state, workspace, &task.id)
                .await
                .map(|(previous, _)| previous)
        });
        let task_exists = store.task(workspace, &task.id).unwrap().is_some();
        let worktree_exists = Path::new(&entry.path).exists();
        let branch_exists = branch_present(&root, entry.branch.as_deref().unwrap());

        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(state_root).ok();
        assert!(
            continued.is_err()
                && removed.is_ok()
                && !task_exists
                && !worktree_exists
                && !branch_exists,
            "Continue: {continued:?}, Remove: {removed:?}, task: {task_exists}, worktree: {worktree_exists}, branch: {branch_exists}"
        );
    }
}
