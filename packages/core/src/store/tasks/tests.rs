use std::sync::{Arc, Barrier};

use super::*;
use crate::store::PlanStep;

fn plan() -> PlanDetails {
    PlanDetails {
        objective: "Ship the queue persistence layer.".into(),
        changes: "Add the task tables and lifecycle store.".into(),
        steps: vec![
            PlanStep {
                title: "Add the migration".into(),
                outcome: "The task tables exist.".into(),
                files: vec!["packages/core/migrations/V4__task_queue.sql".into()],
                components: Vec::new(),
                depends_on: Vec::new(),
                verification: "cargo test passes.".into(),
            },
            PlanStep {
                title: "Add the store".into(),
                outcome: "Tasks can be read and settled.".into(),
                files: vec!["packages/core/src/store/tasks.rs".into()],
                components: Vec::new(),
                depends_on: vec![1],
                verification: "The lifecycle tests pass.".into(),
            },
        ],
        risks: vec!["Progress rows could drift from the plan.".into()],
        questions: Vec::new(),
    }
}

fn new_task(id: &str, workspace: &str, now: i64) -> NewTask {
    NewTask {
        id: id.into(),
        workspace: workspace.into(),
        source_session_id: None,
        title: format!("Task {id}"),
        plan: plan(),
        created_at: now,
    }
}

#[test]
fn creates_reads_and_lists_tasks_by_workspace() {
    let store = Store::in_memory().unwrap();
    store.create_session("source", "/tmp/a", 1).unwrap();
    store
        .connection()
        .unwrap()
        .execute(
            "UPDATE sessions SET title = 'Plan the queue' WHERE id = 'source'",
            [],
        )
        .unwrap();

    let mut first = new_task("t1", "/tmp/a", 10);
    first.source_session_id = Some("source".into());
    let created = store.create_task(first).unwrap();
    assert_eq!(created.status, TaskStatus::Ready);
    assert_eq!(created.source_session_title, "Plan the queue");
    assert_eq!(created.steps.len(), 2);
    assert_eq!(created.steps[1].number, 2);
    assert_eq!(created.steps[1].depends_on, vec![1]);
    assert_eq!(created.steps[0].status, TaskStepStatus::Pending);
    assert_eq!(created.steps[0].commit_sha, None);

    store.create_task(new_task("t3", "/tmp/a", 20)).unwrap();
    store.create_task(new_task("t2", "/tmp/a", 20)).unwrap();
    store.create_task(new_task("other", "/tmp/b", 30)).unwrap();
    let started = store.claim_task("/tmp/a", "t1", 40).unwrap();
    assert_eq!(started.updated_at, 40);
    assert!(store.has_running_task("/tmp/a").unwrap());
    assert!(!store.has_running_task("/tmp/b").unwrap());

    let tasks = store.list_tasks("/tmp/a").unwrap();
    assert_eq!(
        tasks
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        ["t2", "t3", "t1"]
    );
    assert_eq!(store.list_tasks("/tmp/b").unwrap().len(), 1);
    assert!(store.list_tasks("/tmp/c").unwrap().is_empty());
    assert!(store.task("/tmp/a", "other").unwrap().is_none());
    assert!(store.task("/tmp/b", "other").unwrap().is_some());
}

#[test]
fn reads_step_session_attempt_and_summary() {
    let store = Store::in_memory().unwrap();
    store.create_session("card", "/tmp/a", 2).unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 10).unwrap();
    store
        .connection()
        .unwrap()
        .execute(
            "INSERT INTO task_steps \
                     (task_id, step, status, session_id, attempt, summary) \
                 VALUES ('t1', 1, 'running', 'card', 2, 'Earlier card summary')",
            [],
        )
        .unwrap();

    let task = store.task("/tmp/a", "t1").unwrap().unwrap();
    assert_eq!(task.current_step, Some(1));
    assert_eq!(task.steps[0].session_id.as_deref(), Some("card"));
    assert_eq!(task.steps[0].attempt, 2);
    assert_eq!(
        task.steps[0].summary.as_deref(),
        Some("Earlier card summary")
    );
    assert_eq!(task.steps[1].session_id, None);
    assert_eq!(task.steps[1].attempt, 0);
    assert_eq!(task.steps[1].summary, None);
}

#[test]
fn current_step_tracks_the_board_focus_not_the_retry_target() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    assert_eq!(
        store.task("/tmp/a", "t1").unwrap().unwrap().current_step,
        None
    );

    store.claim_task("/tmp/a", "t1", 10).unwrap();
    assert_eq!(
        store.task("/tmp/a", "t1").unwrap().unwrap().current_step,
        Some(1)
    );

    store.start_task_step("t1", 1, None, 11).unwrap();
    assert_eq!(
        store.task("/tmp/a", "t1").unwrap().unwrap().current_step,
        Some(1)
    );

    store
        .finish_task_step("t1", 1, None, None, "Done", 12)
        .unwrap();
    store.start_task_step("t1", 2, None, 13).unwrap();
    assert_eq!(
        store.task("/tmp/a", "t1").unwrap().unwrap().current_step,
        Some(2)
    );

    store
        .fail_task_step("t1", 2, Some("Verification failed"), 14)
        .unwrap();
    assert_eq!(
        store.task("/tmp/a", "t1").unwrap().unwrap().current_step,
        None,
        "a failed card is not the board focus"
    );
}

#[test]
fn claims_one_card_at_a_time_and_retries_with_a_new_attempt() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    assert_eq!(store.claim_step("t1", 1, 5).unwrap(), StepClaim::NotRunning);

    store.claim_task("/tmp/a", "t1", 10).unwrap();
    assert_eq!(
        store.claim_step("t1", 1, 11).unwrap(),
        StepClaim::Started(1)
    );
    let started = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(started.steps[0].status, TaskStepStatus::Running);
    assert_eq!(started.steps[0].attempt, 1);
    assert_eq!(started.steps[0].session_id, None);
    assert_eq!(
        store.claim_step("t1", 1, 12).unwrap(),
        StepClaim::AlreadyRunning(1)
    );
    let error = store.claim_step("t1", 2, 13).unwrap_err();
    assert!(error.contains("already running"), "{error}");

    store
        .fail_task_step("t1", 1, Some("The build is broken"), 14)
        .unwrap();
    assert_eq!(
        store.claim_step("t1", 1, 15).unwrap(),
        StepClaim::Started(2)
    );
    let retried = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(retried.steps[0].status, TaskStepStatus::Running);
    assert_eq!(retried.steps[0].attempt, 2);
    assert_eq!(retried.steps[0].note, None);
    let timing = store
        .connection()
        .unwrap()
        .query_row(
            "SELECT started_at, finished_at FROM task_steps \
                 WHERE task_id = 't1' AND step = 1",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .unwrap();
    assert_eq!(timing.0, 15);
    assert_eq!(timing.1, None);
}

#[test]
fn claim_step_rejects_a_jump_and_a_done_card() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 10).unwrap();

    let error = store.claim_step("t1", 2, 11).unwrap_err();
    assert!(error.contains("step 1"), "{error}");
    let error = store.claim_step("t1", 3, 12).unwrap_err();
    assert!(error.contains("not part"), "{error}");
    assert_eq!(
        store.claim_step("t1", 1, 13).unwrap(),
        StepClaim::Started(1)
    );
    store
        .finish_task_step("t1", 1, None, None, "first done", 14)
        .unwrap();
    let error = store.claim_step("t1", 1, 15).unwrap_err();
    assert!(error.contains("step 2"), "{error}");
    assert_eq!(
        store.claim_step("t1", 2, 16).unwrap(),
        StepClaim::Started(1)
    );
}

#[test]
fn concurrent_step_claims_have_one_winner() {
    let root = crate::tools::test_support::temp_root("store-task-step-claim");
    let path = root.join("oaklet.db");
    let first = Store::open(&path).unwrap();
    let second = Store::open(&path).unwrap();
    first.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    first.claim_task("/tmp/a", "t1", 2).unwrap();

    let barrier = Arc::new(Barrier::new(8));
    let handles = (0..8)
        .map(|index| {
            let store = if index % 2 == 0 {
                first.clone()
            } else {
                second.clone()
            };
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                store.claim_step("t1", 1, 10).unwrap()
            })
        })
        .collect::<Vec<_>>();
    let claims = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    let started = claims
        .iter()
        .filter_map(|claim| match claim {
            StepClaim::Started(attempt) => Some(*attempt),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(started, [1]);
    assert_eq!(
        claims
            .iter()
            .filter(|claim| **claim == StepClaim::AlreadyRunning(1))
            .count(),
        7
    );
    let step = first.task_by_id("t1").unwrap().unwrap().steps[0].clone();
    assert_eq!(step.status, TaskStepStatus::Running);
    assert_eq!(step.attempt, 1);
    drop(first);
    drop(second);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn creates_card_sessions_and_attaches_the_task_worktree() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 2).unwrap();

    let session = store.create_task_card_session("card", "/tmp/a", 3).unwrap();
    assert_eq!(session.id, "card");
    assert_eq!(session.workspace, "/tmp/a");
    assert_eq!(session.title, "");
    assert_eq!(session.turns, 0);
    let kind: String = store
        .connection()
        .unwrap()
        .query_row("SELECT kind FROM sessions WHERE id = 'card'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(kind, "task_card");

    assert_eq!(store.claim_step("t1", 1, 4).unwrap(), StepClaim::Started(1));
    store.set_step_session("t1", 1, "card").unwrap();
    let attached = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(attached.steps[0].session_id.as_deref(), Some("card"));
    let error = store.set_step_session("t1", 2, "card").unwrap_err();
    assert!(error.contains("not found"), "{error}");

    store
        .attach_task_worktree("t1", "/tmp/a/.agents/worktrees/t1", Some("oaklet-t1"), 5)
        .unwrap();
    let attached = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(
        attached.worktree_path.as_deref(),
        Some("/tmp/a/.agents/worktrees/t1")
    );
    assert_eq!(attached.branch.as_deref(), Some("oaklet-t1"));

    store
        .settle_task("t1", TaskStatus::Paused, None, 6)
        .unwrap();
    let error = store
        .attach_task_worktree("t1", "/tmp/a/other", None, 7)
        .unwrap_err();
    assert!(error.contains("no longer running"), "{error}");
}

#[test]
fn finish_task_step_records_the_summary() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 2).unwrap();
    store.claim_step("t1", 1, 3).unwrap();
    store
        .finish_task_step("t1", 1, Some("abc123"), Some("note"), "What changed", 4)
        .unwrap();
    let task = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(task.steps[0].summary.as_deref(), Some("What changed"));
    assert_eq!(task.steps[0].note.as_deref(), Some("note"));
    assert_eq!(task.steps[0].commit_sha.as_deref(), Some("abc123"));

    let error = store
        .finish_task_step("t1", 2, None, None, "  ", 5)
        .unwrap_err();
    assert!(error.contains("summary"), "{error}");
    let task = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(task.steps[1].status, TaskStepStatus::Pending);
    assert_eq!(task.steps[1].summary, None);

    store
        .finish_task_step("t1", 2, None, None, "Second done", 5)
        .unwrap();
    let task = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(task.steps[1].summary.as_deref(), Some("Second done"));
}

#[test]
fn claims_a_task_once_and_allows_one_running_task_per_workspace() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.create_task(new_task("t2", "/tmp/a", 2)).unwrap();
    store.create_task(new_task("t3", "/tmp/b", 3)).unwrap();

    let claimed = store.claim_task("/tmp/a", "t1", 10).unwrap();
    assert_eq!(claimed.status, TaskStatus::Running);
    assert_eq!(claimed.updated_at, 10);

    let error = store.claim_task("/tmp/a", "t1", 11).unwrap_err();
    assert!(error.contains("already running"), "{error}");
    let error = store.claim_task("/tmp/a", "t2", 12).unwrap_err();
    assert!(error.contains("Another task"), "{error}");
    assert_eq!(
        store.task("/tmp/a", "t2").unwrap().unwrap().status,
        TaskStatus::Ready
    );
    assert_eq!(
        store.claim_task("/tmp/b", "t3", 13).unwrap().status,
        TaskStatus::Running
    );

    let index_exists: bool = store
        .connection()
        .unwrap()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master \
                 WHERE type = 'index' AND name = 'tasks_one_running_per_workspace')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(index_exists);
}

#[test]
fn concurrent_claims_have_one_winner() {
    let root = crate::tools::test_support::temp_root("store-task-claim");
    let path = root.join("oaklet.db");
    let first = Store::open(&path).unwrap();
    let second = Store::open(&path).unwrap();
    first.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    let barrier = Arc::new(Barrier::new(8));
    let handles = (0..8)
        .map(|index| {
            let store = if index % 2 == 0 {
                first.clone()
            } else {
                second.clone()
            };
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                store.claim_task("/tmp/a", "t1", 10).is_ok()
            })
        })
        .collect::<Vec<_>>();
    let winners = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .filter(|won| *won)
        .count();
    assert_eq!(winners, 1);
    drop(first);
    drop(second);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn deleting_the_source_chat_keeps_the_task() {
    let store = Store::in_memory().unwrap();
    store.create_session("source", "/tmp/a", 1).unwrap();
    let mut task = new_task("t1", "/tmp/a", 2);
    task.source_session_id = Some("source".into());
    store.create_task(task).unwrap();

    store
        .connection()
        .unwrap()
        .execute("DELETE FROM sessions WHERE id = 'source'", [])
        .unwrap();
    let task = store.task("/tmp/a", "t1").unwrap().unwrap();
    assert_eq!(task.source_session_id, None);
    assert_eq!(task.source_session_title, "");
    assert_eq!(task.steps.len(), 2);
}

#[test]
fn settles_tasks_and_never_leaves_a_running_step() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 10).unwrap();
    {
        let conn = store.connection().unwrap();
        conn.execute(
            "INSERT INTO task_steps (task_id, step, status, started_at) \
                 VALUES ('t1', 1, 'running', 10), ('t1', 2, 'done', 11)",
            [],
        )
        .unwrap();
    }
    assert!(!store.all_steps_done("t1").unwrap());

    store
        .settle_task("t1", TaskStatus::Paused, Some("Stopped."), 20)
        .unwrap();
    let paused = store.task("/tmp/a", "t1").unwrap().unwrap();
    assert_eq!(paused.status, TaskStatus::Paused);
    assert_eq!(paused.error.as_deref(), Some("Stopped."));
    assert_eq!(paused.steps[0].status, TaskStepStatus::Failed);
    assert_eq!(paused.steps[0].note.as_deref(), Some("Stopped."));
    assert_eq!(paused.steps[1].status, TaskStepStatus::Done);
    assert!(!store.all_steps_done("t1").unwrap());
    store
        .settle_task("t1", TaskStatus::Paused, Some("Stopped again."), 25)
        .unwrap();
    assert_eq!(
        store
            .task("/tmp/a", "t1")
            .unwrap()
            .unwrap()
            .error
            .as_deref(),
        Some("Stopped.")
    );

    store
        .connection()
        .unwrap()
        .execute(
            "UPDATE task_steps SET status = 'done', note = NULL WHERE task_id = 't1'",
            [],
        )
        .unwrap();
    assert!(store.all_steps_done("t1").unwrap());
    store.settle_task("t1", TaskStatus::Done, None, 29).unwrap();
    assert_eq!(
        store.task("/tmp/a", "t1").unwrap().unwrap().status,
        TaskStatus::Paused,
        "a stale settlement must respect Stop"
    );
    store.claim_task("/tmp/a", "t1", 29).unwrap();
    store.settle_task("t1", TaskStatus::Done, None, 30).unwrap();
    let done = store.task("/tmp/a", "t1").unwrap().unwrap();
    assert_eq!(done.status, TaskStatus::Done);
    assert_eq!(done.error, None);
    assert_eq!(done.updated_at, 30);
}

#[test]
fn removes_idle_tasks_with_their_card_sessions_and_progress() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.create_task_card_session("card", "/tmp/a", 2).unwrap();
    {
        let conn = store.connection().unwrap();
        conn.execute(
            "INSERT INTO task_steps (task_id, step, status, session_id) \
                 VALUES ('t1', 1, 'done', 'card')",
            [],
        )
        .unwrap();
    }
    store.remove_task("/tmp/a", "t1").unwrap();
    assert!(store.task("/tmp/a", "t1").unwrap().is_none());
    let steps: i64 = store
        .connection()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM task_steps", [], |row| row.get(0))
        .unwrap();
    assert_eq!(steps, 0);
    assert!(store.session_kind("card").unwrap().is_none());

    store.create_task(new_task("t2", "/tmp/a", 2)).unwrap();
    store.claim_task("/tmp/a", "t2", 3).unwrap();
    let error = store.remove_task("/tmp/a", "t2").unwrap_err();
    assert!(error.contains("Stop the task"), "{error}");
    let error = store.remove_task("/tmp/b", "t2").unwrap_err();
    assert!(error.contains("not found"), "{error}");

    store
        .settle_task("t2", TaskStatus::Paused, None, 4)
        .unwrap();
    store.create_task(new_task("t3", "/tmp/a", 5)).unwrap();
    store.claim_task("/tmp/a", "t3", 6).unwrap();
    store
        .settle_task("t3", TaskStatus::Paused, None, 7)
        .unwrap();
    store.remove_task("/tmp/a", "t3").unwrap();
    assert!(store.task("/tmp/a", "t3").unwrap().is_none());

    store.create_task(new_task("t4", "/tmp/a", 8)).unwrap();
    store.claim_task("/tmp/a", "t4", 9).unwrap();
    store.settle_task("t4", TaskStatus::Done, None, 10).unwrap();
    store.remove_task("/tmp/a", "t4").unwrap();
    assert!(store.task("/tmp/a", "t4").unwrap().is_none());
}

#[test]
fn repairs_tasks_and_steps_left_running_at_exit() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.create_task(new_task("t2", "/tmp/a", 2)).unwrap();
    store.claim_task("/tmp/a", "t1", 10).unwrap();
    {
        let conn = store.connection().unwrap();
        conn.execute(
            "INSERT INTO task_steps (task_id, step, status, started_at) \
                 VALUES ('t1', 1, 'running', 10)",
            [],
        )
        .unwrap();
    }

    let repaired = store.recover_interrupted_tasks(20).unwrap();
    assert_eq!(repaired, TaskRecovery { tasks: 1, steps: 1 });
    let task = store.task("/tmp/a", "t1").unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(
        task.error.as_deref(),
        Some("Oaklet closed before this task finished.")
    );
    assert_eq!(task.steps[0].status, TaskStepStatus::Failed);
    assert_eq!(
        task.steps[0].note.as_deref(),
        Some("Interrupted when Oaklet closed.")
    );
    assert_eq!(
        store.task("/tmp/a", "t2").unwrap().unwrap().status,
        TaskStatus::Ready
    );
    assert_eq!(
        store.recover_interrupted_tasks(30).unwrap(),
        TaskRecovery::default()
    );
}

#[test]
fn repairs_a_crashed_execution_into_a_resumable_task() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store
        .create_task_card_session("execution", "/tmp/a", 2)
        .unwrap();
    store.claim_task("/tmp/a", "t1", 10).unwrap();
    store
        .attach_task_worktree("t1", "/tmp/a/.agents/worktrees/t1", Some("oaklet-t1"), 11)
        .unwrap();
    store.claim_step("t1", 1, 12).unwrap();
    store.set_step_session("t1", 1, "execution").unwrap();
    store
        .finish_task_step("t1", 1, Some("abc123"), None, "First done", 13)
        .unwrap();
    store.claim_step("t1", 2, 14).unwrap();

    assert_eq!(
        store.recover_interrupted_tasks(20).unwrap(),
        TaskRecovery { tasks: 1, steps: 1 }
    );
    let paused = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(paused.status, TaskStatus::Paused);
    assert_eq!(
        paused.error.as_deref(),
        Some("Oaklet closed before this task finished.")
    );
    assert_eq!(paused.steps[0].status, TaskStepStatus::Done);
    assert_eq!(paused.steps[0].commit_sha.as_deref(), Some("abc123"));
    assert_eq!(
        paused.steps[0].session_id.as_deref(),
        Some("execution"),
        "the crash repair must keep the card session for continuation"
    );
    assert_eq!(paused.steps[1].status, TaskStepStatus::Failed);
    assert_eq!(
        paused.worktree_path.as_deref(),
        Some("/tmp/a/.agents/worktrees/t1")
    );

    let resumed = store.claim_task("/tmp/a", "t1", 30).unwrap();
    assert_eq!(resumed.status, TaskStatus::Running);
    assert_eq!(resumed.error, None);
    assert_eq!(resumed.steps[0].status, TaskStepStatus::Done);
    assert_eq!(resumed.steps[0].session_id.as_deref(), Some("execution"));
    assert_eq!(
        resumed.worktree_path.as_deref(),
        Some("/tmp/a/.agents/worktrees/t1")
    );
}

#[test]
fn a_failed_step_can_be_retried_without_losing_earlier_progress() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 10).unwrap();
    store
        .finish_task_step("t1", 1, Some("abc123"), None, "First done", 11)
        .unwrap();
    store.start_task_step("t1", 2, None, 12).unwrap();
    store
        .fail_task_step("t1", 2, Some("The build is broken"), 13)
        .unwrap();

    let failed = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(failed.steps[1].status, TaskStepStatus::Failed);
    assert_eq!(failed.steps[1].note.as_deref(), Some("The build is broken"));

    store.start_task_step("t1", 2, None, 20).unwrap();
    let retried = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(retried.steps[0].status, TaskStepStatus::Done);
    assert_eq!(retried.steps[0].commit_sha.as_deref(), Some("abc123"));
    assert_eq!(retried.steps[1].status, TaskStepStatus::Running);
    assert_eq!(retried.steps[1].note, None);
    let timing = store
        .connection()
        .unwrap()
        .query_row(
            "SELECT started_at, finished_at FROM task_steps \
                 WHERE task_id = 't1' AND step = 2",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .unwrap();
    assert_eq!(timing.0, 20);
    assert_eq!(timing.1, None, "a retried step is running, not finished");

    store
        .finish_task_step("t1", 2, Some("def456"), None, "Second done", 21)
        .unwrap();
    assert!(store.all_steps_done("t1").unwrap());
}

#[test]
fn records_step_progress_for_the_task_worktree() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 10).unwrap();
    store
        .attach_task_worktree("t1", "/tmp/a/.agents/worktrees/t1", Some("oaklet-t1"), 11)
        .unwrap();

    let running = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(running.id, "t1");
    assert_eq!(
        running.worktree_path.as_deref(),
        Some("/tmp/a/.agents/worktrees/t1")
    );
    assert_eq!(running.branch.as_deref(), Some("oaklet-t1"));
    assert_eq!(running.updated_at, 11);

    store.start_task_step("t1", 1, None, 12).unwrap();
    let started = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(started.steps[0].status, TaskStepStatus::Running);
    assert_eq!(started.updated_at, 12);

    store
        .finish_task_step("t1", 1, Some("abc1234"), None, "First done", 13)
        .unwrap();
    let finished = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(finished.steps[0].status, TaskStepStatus::Done);
    assert_eq!(finished.steps[0].commit_sha.as_deref(), Some("abc1234"));
    assert!(!store.all_steps_done("t1").unwrap());

    store.start_task_step("t1", 2, None, 14).unwrap();
    store
        .fail_task_step("t1", 2, Some("Verification failed"), 15)
        .unwrap();
    let failed = store.task_by_id("t1").unwrap().unwrap();
    assert_eq!(failed.steps[1].status, TaskStepStatus::Failed);
    assert_eq!(failed.steps[1].note.as_deref(), Some("Verification failed"));
    store
        .finish_task_step("t1", 2, None, None, "Second done", 16)
        .unwrap();
    assert!(store.all_steps_done("t1").unwrap());
}

#[test]
fn releases_a_claim_back_to_ready_or_paused() {
    let store = Store::in_memory().unwrap();
    store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
    store.claim_task("/tmp/a", "t1", 2).unwrap();
    store
        .restore_task("t1", TaskStatus::Ready, Some("No worktree"), 3)
        .unwrap();
    let ready = store.task("/tmp/a", "t1").unwrap().unwrap();
    assert_eq!(ready.status, TaskStatus::Ready);
    assert_eq!(ready.error.as_deref(), Some("No worktree"));

    store.claim_task("/tmp/a", "t1", 4).unwrap();
    store
        .restore_task("t1", TaskStatus::Paused, Some("Run failed"), 5)
        .unwrap();
    assert_eq!(
        store.task("/tmp/a", "t1").unwrap().unwrap().status,
        TaskStatus::Paused
    );
    let error = store
        .restore_task("t1", TaskStatus::Done, None, 6)
        .unwrap_err();
    assert!(error.contains("ready or paused"), "{error}");
}
