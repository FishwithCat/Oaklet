//! Queue tasks and their per-step progress.
//!
//! A task owns an immutable decomposed plan. `task_steps` contains only the
//! mutable progress rows, so a missing row means the step is still pending.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{PlanDetails, Store};

const TASK_COLUMNS: &str = "t.id, t.source_session_id, t.title, t.plan, t.status, \
     t.priority, t.session_id, t.worktree_path, t.branch, t.error, t.created_at, \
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

/// Queue ordering only; it never changes the order steps run in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    Low,
    #[default]
    Normal,
    High,
    Urgent,
}

impl TaskPriority {
    fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "low" => Ok(Self::Low),
            "normal" => Ok(Self::Normal),
            "high" => Ok(Self::High),
            "urgent" => Ok(Self::Urgent),
            other => Err(format!("Unknown task priority: {other}")),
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
    pub priority: TaskPriority,
    pub objective: String,
    pub changes: String,
    pub steps: Vec<TaskStepView>,
    pub risks: Vec<String>,
    pub questions: Vec<String>,
    pub source_session_id: Option<String>,
    pub source_session_title: String,
    pub session_id: Option<String>,
    pub current_step: Option<u64>,
    pub branch: Option<String>,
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
    pub priority: TaskPriority,
    pub created_at: i64,
}

/// Rows changed when repairing tasks left running by an application exit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskRecovery {
    pub tasks: usize,
    pub steps: usize,
}

struct StoredTask {
    id: String,
    source_session_id: Option<String>,
    title: String,
    plan: String,
    status: String,
    priority: String,
    session_id: Option<String>,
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
             priority, session_id, worktree_path, branch, error, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'ready', ?6, NULL, NULL, NULL, NULL, ?7, ?7)",
            params![
                task.id,
                task.workspace,
                task.source_session_id,
                task.title,
                plan,
                task.priority.as_str(),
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

    /// The task whose execution chat is this session.
    pub fn task_for_session(&self, session_id: &str) -> Result<Option<TaskView>, String> {
        let conn = self.connection()?;
        let stored = conn
            .query_row(
                &format!(
                    "SELECT {TASK_COLUMNS} FROM tasks t \
                     LEFT JOIN sessions s ON s.id = t.source_session_id \
                     WHERE t.session_id = ?1"
                ),
                [session_id],
                read_stored,
            )
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        stored.map(|task| Self::hydrate(&conn, task)).transpose()
    }

    /// Point a claimed task at the execution session and worktree it created.
    pub fn attach_task_session(
        &self,
        id: &str,
        session_id: &str,
        worktree_path: &str,
        branch: Option<&str>,
        now: i64,
    ) -> Result<(), String> {
        let conn = self.connection()?;
        let updated = conn
            .execute(
                "UPDATE tasks SET session_id = ?2, worktree_path = ?3, branch = ?4, \
                 updated_at = ?5 WHERE id = ?1 AND status = 'running'",
                params![id, session_id, worktree_path, branch, now],
            )
            .map_err(|error| format!("Could not attach the task session: {error}"))?;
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

    /// Record that one planned step started.
    pub fn start_task_step(
        &self,
        task_id: &str,
        step: u64,
        note: Option<&str>,
        now: i64,
    ) -> Result<(), String> {
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO task_steps (task_id, step, status, note, started_at) \
             VALUES (?1, ?2, 'running', ?3, ?4) \
             ON CONFLICT(task_id, step) DO UPDATE SET \
                 status = 'running', note = excluded.note, \
                 started_at = CASE WHEN task_steps.status = 'running' \
                     THEN task_steps.started_at ELSE excluded.started_at END, \
                 finished_at = NULL",
            params![task_id, step as i64, note, now],
        )
        .map_err(|error| format!("Could not start the task step: {error}"))?;
        Self::touch_task(&conn, task_id, now)
    }

    /// Record a completed step and the commit that captured it.
    pub fn finish_task_step(
        &self,
        task_id: &str,
        step: u64,
        commit_sha: Option<&str>,
        note: Option<&str>,
        now: i64,
    ) -> Result<(), String> {
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO task_steps \
                 (task_id, step, status, note, commit_sha, started_at, finished_at) \
             VALUES (?1, ?2, 'done', ?3, ?4, ?5, ?5) \
             ON CONFLICT(task_id, step) DO UPDATE SET \
                 status = 'done', note = excluded.note, \
                 commit_sha = excluded.commit_sha, \
                 started_at = COALESCE(task_steps.started_at, excluded.started_at), \
                 finished_at = excluded.finished_at",
            params![task_id, step as i64, note, commit_sha, now],
        )
        .map_err(|error| format!("Could not finish the task step: {error}"))?;
        Self::touch_task(&conn, task_id, now)
    }

    /// Record a blocked step without committing its changes.
    pub fn fail_task_step(
        &self,
        task_id: &str,
        step: u64,
        note: Option<&str>,
        now: i64,
    ) -> Result<(), String> {
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO task_steps \
                 (task_id, step, status, note, started_at, finished_at) \
             VALUES (?1, ?2, 'failed', ?3, ?4, ?4) \
             ON CONFLICT(task_id, step) DO UPDATE SET \
                 status = 'failed', note = excluded.note, \
                 started_at = COALESCE(task_steps.started_at, excluded.started_at), \
                 finished_at = excluded.finished_at",
            params![task_id, step as i64, note, now],
        )
        .map_err(|error| format!("Could not fail the task step: {error}"))?;
        Self::touch_task(&conn, task_id, now)
    }

    fn touch_task(conn: &Connection, id: &str, now: i64) -> Result<(), String> {
        conn.execute(
            "UPDATE tasks SET updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )
        .map_err(|error| format!("Could not update the task: {error}"))?;
        Ok(())
    }

    /// All tasks in one workspace, newest update first.
    pub fn list_tasks(&self, workspace: &str) -> Result<Vec<TaskView>, String> {
        let conn = self.connection()?;
        let stored = {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM tasks t \
                     LEFT JOIN sessions s ON s.id = t.source_session_id \
                     WHERE t.workspace = ?1 ORDER BY t.updated_at DESC, t.id ASC"
                ))
                .map_err(|error| format!("Could not read tasks: {error}"))?;
            let rows = statement
                .query_map([workspace], read_stored)
                .map_err(|error| format!("Could not read tasks: {error}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("Could not read tasks: {error}"))?
        };
        stored
            .into_iter()
            .map(|task| Self::hydrate(&conn, task))
            .collect()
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

    /// Move a started task to its terminal or paused state.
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
            .transaction()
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
        if current == status.as_str() {
            return tx
                .commit()
                .map_err(|error| format!("Could not settle the task: {error}"));
        }
        if current == "done" && status == TaskStatus::Paused {
            return tx
                .commit()
                .map_err(|error| format!("Could not settle the task: {error}"));
        }
        if status == TaskStatus::Paused {
            tx.execute(
                "UPDATE task_steps SET status = 'failed', \
                 note = COALESCE(note, 'Interrupted before completion'), finished_at = ?2 \
                 WHERE task_id = ?1 AND status = 'running'",
                params![id, now],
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

    /// Remove a not-yet-started task and cascade its progress rows.
    pub fn remove_task(&self, workspace: &str, id: &str) -> Result<(), String> {
        let conn = self.connection()?;
        let removed = conn
            .execute(
                "DELETE FROM tasks WHERE id = ?1 AND workspace = ?2 AND status = 'ready'",
                params![id, workspace],
            )
            .map_err(|error| format!("Could not remove the task: {error}"))?;
        if removed == 1 {
            return Ok(());
        }
        let status = conn
            .query_row(
                "SELECT status FROM tasks WHERE id = ?1 AND workspace = ?2",
                params![id, workspace],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        match status {
            None => Err("Task not found in this workspace.".into()),
            Some(_) => Err("Only ready tasks can be removed.".into()),
        }
    }

    /// Change queue ordering without touching the plan or step order.
    pub fn set_task_priority(
        &self,
        workspace: &str,
        id: &str,
        priority: TaskPriority,
        now: i64,
    ) -> Result<TaskView, String> {
        let conn = self.connection()?;
        let updated = conn
            .execute(
                "UPDATE tasks SET priority = ?1, updated_at = ?2 \
                 WHERE id = ?3 AND workspace = ?4",
                params![priority.as_str(), now, id, workspace],
            )
            .map_err(|error| format!("Could not update the task priority: {error}"))?;
        if updated == 0 {
            return Err("Task not found in this workspace.".into());
        }
        Self::task_with(&conn, workspace, id)?
            .ok_or_else(|| "The updated task disappeared.".to_string())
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

    fn hydrate(conn: &Connection, task: StoredTask) -> Result<TaskView, String> {
        let status = TaskStatus::parse(&task.status)
            .map_err(|error| format!("Invalid task row: {error}"))?;
        let priority = TaskPriority::parse(&task.priority)
            .map_err(|error| format!("Invalid task row: {error}"))?;
        let plan: PlanDetails = serde_json::from_str(&task.plan)
            .map_err(|error| format!("Invalid task plan: {error}"))?;
        let progress = {
            let mut statement = conn
                .prepare(
                    "SELECT step, status, note, commit_sha, session_id, attempt, summary \
                     FROM task_steps \
                     WHERE task_id = ?1 ORDER BY step",
                )
                .map_err(|error| format!("Could not read task steps: {error}"))?;
            let rows = statement
                .query_map([&task.id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        StoredStep {
                            status: row.get(1)?,
                            note: row.get(2)?,
                            commit_sha: row.get(3)?,
                            session_id: row.get(4)?,
                            attempt: row.get::<_, i64>(5)?.max(0) as u32,
                            summary: row.get(6)?,
                        },
                    ))
                })
                .map_err(|error| format!("Could not read task steps: {error}"))?;
            rows.collect::<Result<HashMap<_, _>, _>>()
                .map_err(|error| format!("Could not read task steps: {error}"))?
        };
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
            priority,
            objective: plan.objective,
            changes: plan.changes,
            steps,
            risks: plan.risks,
            questions: plan.questions,
            source_session_id: task.source_session_id,
            source_session_title: task.source_session_title,
            session_id: task.session_id,
            current_step: None,
            branch: task.branch,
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
        priority: row.get(5)?,
        session_id: row.get(6)?,
        worktree_path: row.get(7)?,
        branch: row.get(8)?,
        error: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        source_session_title: row.get(12)?,
    })
}

#[cfg(test)]
mod tests {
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
            priority: TaskPriority::Normal,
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
        first.priority = TaskPriority::High;
        let created = store.create_task(first).unwrap();
        assert_eq!(created.status, TaskStatus::Ready);
        assert_eq!(created.priority, TaskPriority::High);
        assert_eq!(created.source_session_title, "Plan the queue");
        assert_eq!(created.steps.len(), 2);
        assert_eq!(created.steps[1].number, 2);
        assert_eq!(created.steps[1].depends_on, vec![1]);
        assert_eq!(created.steps[0].status, TaskStepStatus::Pending);
        assert_eq!(created.steps[0].commit_sha, None);

        store.create_task(new_task("t2", "/tmp/a", 20)).unwrap();
        store.create_task(new_task("other", "/tmp/b", 30)).unwrap();

        let tasks = store.list_tasks("/tmp/a").unwrap();
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            ["t2", "t1"]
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

        store.finish_task_step("t1", 1, None, None, 12).unwrap();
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
        assert_eq!(
            paused.steps[0].note.as_deref(),
            Some("Interrupted before completion")
        );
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
        store.settle_task("t1", TaskStatus::Done, None, 30).unwrap();
        let done = store.task("/tmp/a", "t1").unwrap().unwrap();
        assert_eq!(done.status, TaskStatus::Done);
        assert_eq!(done.error, None);
        assert_eq!(done.updated_at, 30);
    }

    #[test]
    fn removes_only_ready_tasks_and_cascades_progress() {
        let store = Store::in_memory().unwrap();
        store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
        {
            let conn = store.connection().unwrap();
            conn.execute(
                "INSERT INTO task_steps (task_id, step, status) VALUES ('t1', 1, 'done')",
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

        store.create_task(new_task("t2", "/tmp/a", 2)).unwrap();
        store.claim_task("/tmp/a", "t2", 3).unwrap();
        let error = store.remove_task("/tmp/a", "t2").unwrap_err();
        assert!(error.contains("Only ready"), "{error}");
        let error = store.remove_task("/tmp/b", "t2").unwrap_err();
        assert!(error.contains("not found"), "{error}");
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
        store.create_session("execution", "/tmp/a", 2).unwrap();
        store.claim_task("/tmp/a", "t1", 10).unwrap();
        store
            .attach_task_session(
                "t1",
                "execution",
                "/tmp/a/.agents/worktrees/t1",
                Some("oaklet-t1"),
                11,
            )
            .unwrap();
        store
            .finish_task_step("t1", 1, Some("abc123"), None, 12)
            .unwrap();
        store.start_task_step("t1", 2, None, 13).unwrap();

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
        assert_eq!(paused.steps[1].status, TaskStepStatus::Failed);
        assert_eq!(
            paused.session_id.as_deref(),
            Some("execution"),
            "the crash repair must keep the worktree and chat for continuation"
        );
        assert_eq!(
            paused.worktree_path.as_deref(),
            Some("/tmp/a/.agents/worktrees/t1")
        );
        assert_eq!(
            store
                .task_for_session("execution")
                .unwrap()
                .map(|task| task.id),
            Some("t1".to_string())
        );

        let resumed = store.claim_task("/tmp/a", "t1", 30).unwrap();
        assert_eq!(resumed.status, TaskStatus::Running);
        assert_eq!(resumed.error, None);
        assert_eq!(resumed.steps[0].status, TaskStepStatus::Done);
        assert_eq!(
            resumed.session_id.as_deref(),
            Some("execution"),
            "continuing reuses the original execution chat"
        );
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
            .finish_task_step("t1", 1, Some("abc123"), None, 11)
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
            .finish_task_step("t1", 2, Some("def456"), None, 21)
            .unwrap();
        assert!(store.all_steps_done("t1").unwrap());
    }

    #[test]
    fn updates_priority_without_reordering_steps() {
        let store = Store::in_memory().unwrap();
        store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
        let updated = store
            .set_task_priority("/tmp/a", "t1", TaskPriority::Urgent, 5)
            .unwrap();
        assert_eq!(updated.priority, TaskPriority::Urgent);
        assert_eq!(updated.updated_at, 5);
        assert_eq!(updated.steps[0].number, 1);
        assert_eq!(updated.steps[1].number, 2);
        let error = store
            .set_task_priority("/tmp/b", "t1", TaskPriority::Low, 6)
            .unwrap_err();
        assert!(error.contains("not found"), "{error}");
    }

    #[test]
    fn records_step_progress_and_links_the_execution_session() {
        let store = Store::in_memory().unwrap();
        store.create_task(new_task("t1", "/tmp/a", 1)).unwrap();
        store.create_session("run-session", "/tmp/a", 2).unwrap();
        store.claim_task("/tmp/a", "t1", 10).unwrap();
        store
            .attach_task_session(
                "t1",
                "run-session",
                "/tmp/a/.agents/worktrees/t1",
                Some("oaklet-t1"),
                11,
            )
            .unwrap();

        let running = store.task_for_session("run-session").unwrap().unwrap();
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
            .finish_task_step("t1", 1, Some("abc1234"), None, 13)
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
        store.finish_task_step("t1", 2, None, None, 16).unwrap();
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
}
