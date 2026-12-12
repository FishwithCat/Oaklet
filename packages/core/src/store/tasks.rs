//! Queue tasks and their per-step progress.
//!
//! A task owns an immutable decomposed plan. `task_steps` contains only the
//! mutable progress rows, so a missing row means the step is still pending.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{PlanDetails, Store};

mod steps;

const TASK_COLUMNS: &str = "t.id, t.source_session_id, t.title, t.plan, t.status, \
     t.worktree_path, t.branch, t.error, t.created_at, \
     t.updated_at, COALESCE(s.title, '')";

/// Lifecycle of a queued task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Decomposed but not started.
    Ready,
    /// Claimed by an execution session.
    Running,
    /// Stopped, failed, or interrupted before every step finished.
    Paused,
    /// Every planned step finished.
    Done,
}

impl TaskStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "ready" => Ok(Self::Ready),
            "running" => Ok(Self::Running),
            "paused" => Ok(Self::Paused),
            "done" => Ok(Self::Done),
            other => Err(format!("Unknown task status: {other}")),
        }
    }
}

/// Progress of one planned step. `Pending` has no row in `task_steps`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStepStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
}

impl TaskStepStatus {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "running" => Ok(Self::Running),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            other => Err(format!("Unknown task step status: {other}")),
        }
    }
}

/// One plan step merged with its mutable progress row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStepView {
    pub number: u64,
    pub title: String,
    pub outcome: String,
    pub files: Vec<String>,
    pub components: Vec<String>,
    pub depends_on: Vec<u64>,
    pub verification: String,
    pub status: TaskStepStatus,
    pub note: Option<String>,
    pub commit_sha: Option<String>,
    pub session_id: Option<String>,
    pub attempt: u32,
    pub summary: Option<String>,
}

/// A queued task with its complete plan and current progress.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub id: String,
    pub title: String,
    pub status: TaskStatus,
    pub objective: String,
    pub changes: String,
    pub steps: Vec<TaskStepView>,
    pub risks: Vec<String>,
    pub questions: Vec<String>,
    pub source_session_id: Option<String>,
    pub source_session_title: String,
    pub current_step: Option<u64>,
    pub branch: Option<String>,
    /// Local branches whose tip already contains this task's branch.
    ///
    /// Filled by the task list from Git; a merge can happen in a chat or
    /// outside Oaklet, so this is never trusted from the stored row.
    pub merged_into: Vec<String>,
    pub worktree_path: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl TaskView {
    /// The card the Queue board highlights.
    ///
    /// This is UI focus only. Execution asks `first_unfinished` instead, which
    /// also returns a failed card. Keep the rule in one place so the frontend
    /// and the board do not drift.
    pub fn current_step(&self) -> Option<u64> {
        if let Some(running) = self
            .steps
            .iter()
            .find(|step| step.status == TaskStepStatus::Running)
        {
            return Some(running.number);
        }
        if self.status != TaskStatus::Running {
            return None;
        }
        if self
            .steps
            .iter()
            .any(|step| step.status == TaskStepStatus::Failed)
        {
            return None;
        }
        self.steps
            .iter()
            .find(|step| step.status == TaskStepStatus::Pending)
            .map(|step| step.number)
    }
}

/// Values needed to insert a freshly decomposed `ready` task.
#[derive(Clone, Debug)]
pub struct NewTask {
    pub id: String,
    pub workspace: String,
    pub source_session_id: Option<String>,
    pub title: String,
    pub plan: PlanDetails,
    pub created_at: i64,
}

/// Rows changed when repairing tasks left running by an application exit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskRecovery {
    pub tasks: usize,
    pub steps: usize,
}

/// Outcome of atomically claiming the next card of a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepClaim {
    /// This caller started the card; the value is the new attempt number.
    Started(u32),
    /// Another caller already started this card.
    AlreadyRunning(u64),
    /// The task is no longer running.
    NotRunning,
}

struct StoredTask {
    id: String,
    source_session_id: Option<String>,
    title: String,
    plan: String,
    status: String,
    worktree_path: Option<String>,
    branch: Option<String>,
    error: Option<String>,
    created_at: i64,
    updated_at: i64,
    source_session_title: String,
}

struct StoredStep {
    status: String,
    note: Option<String>,
    commit_sha: Option<String>,
    session_id: Option<String>,
    attempt: u32,
    summary: Option<String>,
}

impl Store {
    /// Insert a `ready` task and return the view commands hand to the UI.
    pub fn create_task(&self, task: NewTask) -> Result<TaskView, String> {
        let plan = serde_json::to_string(&task.plan)
            .map_err(|error| format!("Could not encode the task plan: {error}"))?;
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO tasks (id, workspace, source_session_id, title, plan, status, \
             created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'ready', ?6, ?6)",
            params![
                task.id,
                task.workspace,
                task.source_session_id,
                task.title,
                plan,
                task.created_at,
            ],
        )
        .map_err(|error| format!("Could not create the task: {error}"))?;
        Self::task_with(&conn, &task.workspace, &task.id)?
            .ok_or_else(|| "The new task disappeared.".to_string())
    }

    /// Read one task, scoped to its project workspace.
    pub fn task(&self, workspace: &str, id: &str) -> Result<Option<TaskView>, String> {
        let conn = self.connection()?;
        Self::task_with(&conn, workspace, id)
    }

    /// Read one task without a workspace filter.
    ///
    /// Execution commands validate the workspace before they get here; the
    /// step tool only knows the task id carried by its run.
    pub fn task_by_id(&self, id: &str) -> Result<Option<TaskView>, String> {
        let conn = self.connection()?;
        let stored = conn
            .query_row(
                &format!(
                    "SELECT {TASK_COLUMNS} FROM tasks t \
                     LEFT JOIN sessions s ON s.id = t.source_session_id \
                     WHERE t.id = ?1"
                ),
                [id],
                read_stored,
            )
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        stored.map(|task| Self::hydrate(&conn, task)).transpose()
    }

    /// The project checkout a task belongs to.
    pub fn task_workspace(&self, id: &str) -> Result<Option<String>, String> {
        let conn = self.connection()?;
        conn.query_row("SELECT workspace FROM tasks WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()
        .map_err(|error| format!("Could not read the task workspace: {error}"))
    }

    /// Point a claimed task at the worktree it created.
    pub fn attach_task_worktree(
        &self,
        id: &str,
        worktree_path: &str,
        branch: Option<&str>,
        now: i64,
    ) -> Result<(), String> {
        let conn = self.connection()?;
        let updated = conn
            .execute(
                "UPDATE tasks SET worktree_path = ?2, branch = ?3, updated_at = ?4 \
                 WHERE id = ?1 AND status = 'running'",
                params![id, worktree_path, branch, now],
            )
            .map_err(|error| format!("Could not attach the task worktree: {error}"))?;
        if updated == 0 {
            return Err("The task is no longer running.".into());
        }
        Ok(())
    }

    /// Undo a claim that could not start, without touching step progress.
    pub fn restore_task(
        &self,
        id: &str,
        status: TaskStatus,
        error: Option<&str>,
        now: i64,
    ) -> Result<(), String> {
        if !matches!(status, TaskStatus::Ready | TaskStatus::Paused) {
            return Err("A restarted task must be ready or paused.".into());
        }
        let conn = self.connection()?;
        let updated = conn
            .execute(
                "UPDATE tasks SET status = ?2, error = ?3, updated_at = ?4 \
                 WHERE id = ?1 AND status = 'running'",
                params![id, status.as_str(), error, now],
            )
            .map_err(|error| format!("Could not release the task claim: {error}"))?;
        if updated == 0 {
            return Err("The task is no longer running.".into());
        }
        Ok(())
    }

    /// All tasks in one workspace, newest creation first.
    pub fn list_tasks(&self, workspace: &str) -> Result<Vec<TaskView>, String> {
        let conn = self.connection()?;
        let stored = {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM tasks t \
                     LEFT JOIN sessions s ON s.id = t.source_session_id \
                     WHERE t.workspace = ?1 ORDER BY t.created_at DESC, t.id ASC"
                ))
                .map_err(|error| format!("Could not read tasks: {error}"))?;
            let rows = statement
                .query_map([workspace], read_stored)
                .map_err(|error| format!("Could not read tasks: {error}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("Could not read tasks: {error}"))?
        };
        let mut progress = Self::step_rows(
            &conn,
            "task_id IN (SELECT id FROM tasks WHERE workspace = ?1)",
            workspace,
        )?;
        stored
            .into_iter()
            .map(|task| {
                let steps = progress.remove(&task.id).unwrap_or_default();
                Self::assemble(task, steps)
            })
            .collect()
    }

    pub(crate) fn has_running_task(&self, workspace: &str) -> Result<bool, String> {
        self.connection()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE workspace = ?1 AND status = 'running')",
                [workspace],
                |row| row.get(0),
            )
            .map_err(|error| format!("Could not check for active tasks: {error}"))
    }

    /// Atomically claim a ready or paused task for execution.
    pub fn claim_task(&self, workspace: &str, id: &str, now: i64) -> Result<TaskView, String> {
        let conn = self.connection()?;
        let updated = conn.execute(
            "UPDATE tasks SET status = 'running', error = NULL, updated_at = ?1 \
             WHERE id = ?2 AND workspace = ?3 AND status IN ('ready', 'paused')",
            params![now, id, workspace],
        );
        match updated {
            Ok(1) => {}
            Ok(_) => {
                let status = conn
                    .query_row(
                        "SELECT status FROM tasks WHERE id = ?1 AND workspace = ?2",
                        params![id, workspace],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(|error| format!("Could not read the task: {error}"))?;
                return match status.as_deref() {
                    None => Err("Task not found in this workspace.".into()),
                    Some("running") => Err("This task is already running.".into()),
                    Some(_) => Err("Only ready or paused tasks can be executed.".into()),
                };
            }
            Err(error) if error.to_string().contains("UNIQUE constraint failed") => {
                return Err("Another task in this workspace is already running.".into());
            }
            Err(error) => return Err(format!("Could not claim the task: {error}")),
        }
        Self::task_with(&conn, workspace, id)?
            .ok_or_else(|| "The claimed task disappeared.".to_string())
    }

    /// Move a running task to its terminal or paused state.
    ///
    /// Pausing also fails any step left `running`, so no card is stuck in
    /// progress after a stop, error, or shutdown.
    pub fn settle_task(
        &self,
        id: &str,
        status: TaskStatus,
        error: Option<&str>,
        now: i64,
    ) -> Result<(), String> {
        if !matches!(status, TaskStatus::Paused | TaskStatus::Done) {
            return Err("A task can only settle as paused or done.".into());
        }
        let mut conn = self.connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| format!("Could not settle the task: {error}"))?;
        let current = tx
            .query_row("SELECT status FROM tasks WHERE id = ?1", [id], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        let Some(current) = current else {
            return Err("Task not found.".into());
        };
        if current == "ready" {
            return Err("Cannot settle a task that has not started.".into());
        }
        if current != "running" {
            return Ok(());
        }
        if status == TaskStatus::Paused {
            tx.execute(
                "UPDATE task_steps SET status = 'failed', \
                 note = COALESCE(?3, note, 'Interrupted before completion'), finished_at = ?2 \
                 WHERE task_id = ?1 AND status = 'running'",
                params![id, now, error],
            )
            .map_err(|error| format!("Could not stop the task steps: {error}"))?;
        }
        tx.execute(
            "UPDATE tasks SET status = ?2, error = ?3, updated_at = ?4 WHERE id = ?1",
            params![id, status.as_str(), error, now],
        )
        .map_err(|error| format!("Could not settle the task: {error}"))?;
        tx.commit()
            .map_err(|error| format!("Could not settle the task: {error}"))
    }

    /// Whether every planned step has a `done` progress row.
    pub fn all_steps_done(&self, id: &str) -> Result<bool, String> {
        let conn = self.connection()?;
        let raw = conn
            .query_row("SELECT plan FROM tasks WHERE id = ?1", [id], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        let Some(raw) = raw else {
            return Err("Task not found.".into());
        };
        let plan: PlanDetails =
            serde_json::from_str(&raw).map_err(|error| format!("Invalid task plan: {error}"))?;
        let mut statement = conn
            .prepare("SELECT step FROM task_steps WHERE task_id = ?1 AND status = 'done'")
            .map_err(|error| format!("Could not read task steps: {error}"))?;
        let done = statement
            .query_map([id], |row| row.get::<_, i64>(0))
            .map_err(|error| format!("Could not read task steps: {error}"))?
            .collect::<Result<HashSet<_>, _>>()
            .map_err(|error| format!("Could not read task steps: {error}"))?;
        Ok(!plan.steps.is_empty()
            && (1..=plan.steps.len() as i64).all(|number| done.contains(&number)))
    }

    /// Remove an idle task, its card sessions, and its progress rows.
    ///
    /// Worktree and branch removal happen before this call. Running tasks must
    /// be stopped first so a live run never loses its session mid-turn.
    pub fn remove_task(&self, workspace: &str, id: &str) -> Result<(), String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction()
            .map_err(|error| format!("Could not remove the task: {error}"))?;
        let status = tx
            .query_row(
                "SELECT status FROM tasks WHERE id = ?1 AND workspace = ?2",
                params![id, workspace],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        let Some(status) = status else {
            return Err("Task not found in this workspace.".into());
        };
        if status == "running" {
            return Err("Stop the task before removing it.".into());
        }
        tx.execute(
            "DELETE FROM sessions WHERE kind = 'task_card' AND id IN \
             (SELECT session_id FROM task_steps \
              WHERE task_id = ?1 AND session_id IS NOT NULL)",
            [id],
        )
        .map_err(|error| format!("Could not remove the card sessions: {error}"))?;
        let removed = tx
            .execute(
                "DELETE FROM tasks WHERE id = ?1 AND workspace = ?2",
                params![id, workspace],
            )
            .map_err(|error| format!("Could not remove the task: {error}"))?;
        if removed == 0 {
            return Err("Task not found in this workspace.".into());
        }
        tx.commit()
            .map_err(|error| format!("Could not remove the task: {error}"))
    }

    /// Repair tasks and steps left running by a previous application exit.
    pub fn recover_interrupted_tasks(&self, now: i64) -> Result<TaskRecovery, String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction()
            .map_err(|error| format!("Could not repair interrupted tasks: {error}"))?;
        let tasks = tx
            .execute(
                "UPDATE tasks SET status = 'paused', \
                 error = 'Oaklet closed before this task finished.', updated_at = ?1 \
                 WHERE status = 'running'",
                [now],
            )
            .map_err(|error| format!("Could not repair interrupted tasks: {error}"))?;
        let steps = tx
            .execute(
                "UPDATE task_steps SET status = 'failed', \
                 note = COALESCE(note, 'Interrupted when Oaklet closed.'), \
                 finished_at = COALESCE(finished_at, ?1) \
                 WHERE status = 'running'",
                [now],
            )
            .map_err(|error| format!("Could not repair interrupted task steps: {error}"))?;
        tx.commit()
            .map_err(|error| format!("Could not repair interrupted tasks: {error}"))?;
        Ok(TaskRecovery { tasks, steps })
    }

    fn task_with(conn: &Connection, workspace: &str, id: &str) -> Result<Option<TaskView>, String> {
        let stored = conn
            .query_row(
                &format!(
                    "SELECT {TASK_COLUMNS} FROM tasks t \
                     LEFT JOIN sessions s ON s.id = t.source_session_id \
                     WHERE t.id = ?1 AND t.workspace = ?2"
                ),
                params![id, workspace],
                read_stored,
            )
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        stored.map(|task| Self::hydrate(conn, task)).transpose()
    }

    fn step_rows(
        conn: &Connection,
        predicate: &str,
        value: &str,
    ) -> Result<HashMap<String, HashMap<i64, StoredStep>>, String> {
        let mut statement = conn
            .prepare(&format!(
                "SELECT task_id, step, status, note, commit_sha, session_id, attempt, summary \
             FROM task_steps WHERE {predicate}"
            ))
            .map_err(|e| format!("Could not read task steps: {e}"))?;
        let rows = statement
            .query_map([value], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    StoredStep {
                        status: row.get(2)?,
                        note: row.get(3)?,
                        commit_sha: row.get(4)?,
                        session_id: row.get(5)?,
                        attempt: row.get::<_, i64>(6)?.max(0) as u32,
                        summary: row.get(7)?,
                    },
                ))
            })
            .map_err(|e| format!("Could not read task steps: {e}"))?;
        let mut result = HashMap::new();
        for row in rows {
            let (id, number, step) = row.map_err(|e| format!("Could not read task steps: {e}"))?;
            result
                .entry(id)
                .or_insert_with(HashMap::new)
                .insert(number, step);
        }
        Ok(result)
    }

    fn hydrate(conn: &Connection, task: StoredTask) -> Result<TaskView, String> {
        let progress = Self::step_rows(conn, "task_id = ?1", &task.id)?
            .remove(&task.id)
            .unwrap_or_default();
        Self::assemble(task, progress)
    }

    fn assemble(task: StoredTask, progress: HashMap<i64, StoredStep>) -> Result<TaskView, String> {
        let status = TaskStatus::parse(&task.status)
            .map_err(|error| format!("Invalid task row: {error}"))?;
        let plan: PlanDetails = serde_json::from_str(&task.plan)
            .map_err(|error| format!("Invalid task plan: {error}"))?;
        let steps = plan
            .steps
            .into_iter()
            .enumerate()
            .map(|(index, step)| {
                let number = index as u64 + 1;
                let progress = progress.get(&(number as i64));
                Ok(TaskStepView {
                    number,
                    title: step.title,
                    outcome: step.outcome,
                    files: step.files,
                    components: step.components,
                    depends_on: step.depends_on,
                    verification: step.verification,
                    status: progress
                        .map(|progress| TaskStepStatus::parse(&progress.status))
                        .transpose()?
                        .unwrap_or_default(),
                    note: progress.and_then(|progress| progress.note.clone()),
                    commit_sha: progress.and_then(|progress| progress.commit_sha.clone()),
                    session_id: progress.and_then(|progress| progress.session_id.clone()),
                    attempt: progress.map_or(0, |progress| progress.attempt),
                    summary: progress.and_then(|progress| progress.summary.clone()),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut task = TaskView {
            id: task.id,
            title: task.title,
            status,
            objective: plan.objective,
            changes: plan.changes,
            steps,
            risks: plan.risks,
            questions: plan.questions,
            source_session_id: task.source_session_id,
            source_session_title: task.source_session_title,
            current_step: None,
            branch: task.branch,
            merged_into: Vec::new(),
            worktree_path: task.worktree_path,
            error: task.error,
            created_at: task.created_at,
            updated_at: task.updated_at,
        };
        task.current_step = task.current_step();
        Ok(task)
    }
}

fn read_stored(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredTask> {
    Ok(StoredTask {
        id: row.get(0)?,
        source_session_id: row.get(1)?,
        title: row.get(2)?,
        plan: row.get(3)?,
        status: row.get(4)?,
        worktree_path: row.get(5)?,
        branch: row.get(6)?,
        error: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        source_session_title: row.get(10)?,
    })
}

#[cfg(test)]
mod tests;
