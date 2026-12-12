use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::{PlanDetails, StepClaim, Store, TaskView};
use crate::store::Session;

impl Store {
    /// Atomically start the next card of a task.
    ///
    /// The immediate transaction takes the write lock before reading, so a
    /// Continue click and an automatic advance cannot both start a run.
    pub fn claim_step(&self, task_id: &str, step: u64, now: i64) -> Result<StepClaim, String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| format!("Could not claim the task step: {error}"))?;

        let status = tx
            .query_row("SELECT status FROM tasks WHERE id = ?1", [task_id], |row| {
                row.get::<_, String>(0)
            })
            .optional()
            .map_err(|error| format!("Could not read the task: {error}"))?;
        if status.as_deref() != Some("running") {
            return Ok(StepClaim::NotRunning);
        }

        let running = tx
            .query_row(
                "SELECT step FROM task_steps WHERE task_id = ?1 AND status = 'running' \
                 ORDER BY step LIMIT 1",
                [task_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|error| format!("Could not read the task steps: {error}"))?;
        if let Some(running) = running {
            if running == step as i64 {
                return Ok(StepClaim::AlreadyRunning(step));
            }
            return Err(format!("Step {running} is already running."));
        }

        let plan = tx
            .query_row("SELECT plan FROM tasks WHERE id = ?1", [task_id], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| format!("Could not read the task: {error}"))?;
        let plan: PlanDetails =
            serde_json::from_str(&plan).map_err(|error| format!("Invalid task plan: {error}"))?;
        let steps = plan.steps.len() as u64;
        if step == 0 || step > steps {
            return Err(format!("Step {step} is not part of this task."));
        }

        let done = {
            let mut statement = tx
                .prepare("SELECT step FROM task_steps WHERE task_id = ?1 AND status = 'done'")
                .map_err(|error| format!("Could not read the task steps: {error}"))?;
            let rows = statement
                .query_map([task_id], |row| row.get::<_, i64>(0))
                .map_err(|error| format!("Could not read the task steps: {error}"))?;
            rows.collect::<Result<HashSet<_>, _>>()
                .map_err(|error| format!("Could not read the task steps: {error}"))?
        };
        let first = (1..=steps as i64).find(|number| !done.contains(number));
        match first {
            Some(first) if first == step as i64 => {}
            Some(first) => {
                return Err(format!(
                    "Step {step} cannot start while step {first} is unfinished."
                ));
            }
            None => return Err("Every step in this task is already done.".into()),
        }

        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM task_steps WHERE task_id = ?1 AND step = ?2)",
                params![task_id, step as i64],
                |row| row.get(0),
            )
            .map_err(|error| format!("Could not read the task step: {error}"))?;
        if exists {
            tx.execute(
                "UPDATE task_steps SET status = 'running', attempt = attempt + 1, \
                 note = NULL, started_at = ?3, finished_at = NULL \
                 WHERE task_id = ?1 AND step = ?2",
                params![task_id, step as i64, now],
            )
            .map_err(|error| format!("Could not start the task step: {error}"))?;
        } else {
            tx.execute(
                "INSERT INTO task_steps (task_id, step, status, attempt, started_at) \
                 VALUES (?1, ?2, 'running', 1, ?3)",
                params![task_id, step as i64, now],
            )
            .map_err(|error| format!("Could not start the task step: {error}"))?;
        }
        let attempt: i64 = tx
            .query_row(
                "SELECT attempt FROM task_steps WHERE task_id = ?1 AND step = ?2",
                params![task_id, step as i64],
                |row| row.get(0),
            )
            .map_err(|error| format!("Could not read the task step: {error}"))?;
        Self::touch_task(&tx, task_id, now)?;
        tx.commit()
            .map_err(|error| format!("Could not claim the task step: {error}"))?;
        Ok(StepClaim::Started(attempt.max(0) as u32))
    }

    /// Link the card's chat to its progress row.
    pub fn set_step_session(
        &self,
        task_id: &str,
        step: u64,
        session_id: &str,
    ) -> Result<(), String> {
        let conn = self.connection()?;
        let updated = conn
            .execute(
                "UPDATE task_steps SET session_id = ?3 WHERE task_id = ?1 AND step = ?2",
                params![task_id, step as i64, session_id],
            )
            .map_err(|error| format!("Could not attach the card session: {error}"))?;
        if updated == 0 {
            return Err("The task step was not found.".into());
        }
        Ok(())
    }

    /// Create the hidden chat that records one card's run.
    pub fn create_task_card_session(
        &self,
        id: &str,
        workspace: &str,
        now: i64,
    ) -> Result<Session, String> {
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO sessions (id, workspace, title, turns, created_at, updated_at, kind) \
             VALUES (?1, ?2, '', 0, ?3, ?3, 'task_card')",
            params![id, workspace, now],
        )
        .map_err(|error| format!("Could not create the card session: {error}"))?;
        Self::get_with(&conn, id)?.ok_or_else(|| "The new card session disappeared.".to_string())
    }

    /// The task that owns a card session, if any.
    pub fn task_card_session(&self, session_id: &str) -> Result<Option<TaskView>, String> {
        let task_id = {
            let conn = self.connection()?;
            conn.query_row(
                "SELECT task_id FROM task_steps WHERE session_id = ?1 LIMIT 1",
                [session_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| format!("Could not read the card session: {error}"))?
        };
        task_id
            .map(|task_id| self.task_by_id(&task_id))
            .transpose()
            .map(Option::flatten)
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
        summary: &str,
        now: i64,
    ) -> Result<(), String> {
        let summary = summary.trim();
        if summary.is_empty() {
            return Err("A completed card needs a non-empty summary.".into());
        }
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO task_steps \
                 (task_id, step, status, note, commit_sha, summary, started_at, finished_at) \
             VALUES (?1, ?2, 'done', ?3, ?4, ?5, ?6, ?6) \
             ON CONFLICT(task_id, step) DO UPDATE SET \
                 status = 'done', note = excluded.note, \
                 commit_sha = excluded.commit_sha, \
                 summary = excluded.summary, \
                 started_at = COALESCE(task_steps.started_at, excluded.started_at), \
                 finished_at = excluded.finished_at",
            params![task_id, step as i64, note, commit_sha, Some(summary), now],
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
}
