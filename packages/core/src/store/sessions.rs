//! Session rows, metadata, and UI windows.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::events::{
    append_events, decode_events, latest_plan, next_seq, plan_state, read_events, read_last_step,
    read_page,
};
use super::{
    ContextUsage, EventPayload, NewUserTurn, PlanRecord, PlanState, Session, SessionKind,
    SessionMeta, SessionSummary, SessionWindow, Store,
};
use crate::shared::context::{MessageId, identify};

const SESSION_COLUMNS: &str = "id, workspace, title, turns, created_at, updated_at, \
     context_used, context_window, context_segments";

type SessionRow = (
    String,
    String,
    String,
    i64,
    i64,
    i64,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

fn read_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

fn to_meta(row: SessionRow) -> SessionMeta {
    let (id, workspace, title, turns, _created_at, updated_at, used, window, segments) = row;
    SessionMeta {
        id,
        workspace,
        title,
        turns: turns.max(0) as usize,
        updated_at,
        context: match (used, window) {
            (Some(used), Some(window)) => Some(ContextUsage {
                used: used.max(0) as usize,
                window: window.max(0) as usize,
                segments: segments
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .unwrap_or_default(),
            }),
            _ => None,
        },
    }
}

fn to_session(conn: &Connection, row: SessionRow) -> Result<Session, String> {
    let meta = to_meta(row);
    let events = decode_events(conn, &meta.id)?;
    Ok(Session {
        id: meta.id,
        workspace: meta.workspace,
        title: meta.title,
        turns: meta.turns,
        updated_at: meta.updated_at,
        context: meta.context,
        events,
    })
}

pub(super) fn card_steers_with(conn: &Connection, session: &str) -> Result<Vec<(i64, Value)>, String> {
    Ok(read_events(
        conn,
        "SELECT seq, payload, created_at FROM session_events WHERE session_id = ?1 \
         AND json_extract(payload, '$.display.cardSteer') = 1 ORDER BY seq",
        &[&session],
    )?
    .into_iter()
    .filter_map(|event| match event.payload {
        EventPayload::Message { message, .. } => {
            Some((event.seq, identify(message, MessageId::Stored(event.seq))))
        }
        _ => None,
    })
    .collect())
}

impl Store {
    pub(crate) fn append_card_steer(
        &self,
        session: &str,
        turn: NewUserTurn,
    ) -> Result<i64, String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let seq = next_seq(&tx, session)?;
        let mut message = turn.message;
        let label = format!(
            "Card steer #{seq}. Address and verify this request before completing the card."
        );
        match &mut message["content"] {
            Value::Array(parts) => parts.insert(0, json!({"type": "text", "text": label})),
            content => *content = json!(format!("{label}\n\n{}", content.as_str().unwrap_or(""))),
        }
        append_events(
            &tx,
            session,
            &[EventPayload::Message {
                message,
                display: turn.display,
            }],
            super::now_ms(),
        )?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(seq)
    }

    pub(crate) fn card_steers(&self, session: &str) -> Result<Vec<(i64, Value)>, String> {
        let conn = self.connection()?;
        card_steers_with(&conn, session)
    }

    pub(crate) fn append_card_job_notice(&self, session: &str, text: &str) -> Result<i64, String> {
        let mut conn = self.connection()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        let seq = next_seq(&tx, session)?;
        append_events(
            &tx,
            session,
            &[EventPayload::Notice {
                tone: "muted".into(),
                text: text.into(),
            }],
            super::now_ms(),
        )?;
        tx.commit().map_err(|error| error.to_string())?;
        Ok(seq)
    }

    pub(super) fn get_with(conn: &Connection, id: &str) -> Result<Option<Session>, String> {
        let row = conn
            .query_row(
                &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"),
                [id],
                read_session_row,
            )
            .optional()
            .map_err(|error| format!("Could not read the session: {error}"))?;
        row.map(|row| to_session(conn, row)).transpose()
    }

    pub(super) fn get_meta_with(
        conn: &Connection,
        id: &str,
    ) -> Result<Option<SessionMeta>, String> {
        conn.query_row(
            &format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1"),
            [id],
            read_session_row,
        )
        .optional()
        .map(|row| row.map(to_meta))
        .map_err(|error| format!("Could not read the session: {error}"))
    }

    pub(super) fn get_window_with(
        conn: &Connection,
        id: &str,
        before_seq: Option<i64>,
        limit: usize,
    ) -> Result<Option<SessionWindow>, String> {
        let Some(meta) = Self::get_meta_with(conn, id)? else {
            return Ok(None);
        };
        let events = read_page(conn, id, before_seq, limit)?;
        let has_more = events.first().is_some_and(|event| event.seq > 1);
        let last_usage = read_last_step(conn, id)?;
        Ok(Some(SessionWindow {
            id: meta.id,
            workspace: meta.workspace,
            title: meta.title,
            turns: meta.turns,
            updated_at: meta.updated_at,
            context: meta.context,
            last_usage,
            events,
            has_more,
        }))
    }

    #[cfg(test)]
    pub fn get_session(&self, id: &str) -> Result<Option<Session>, String> {
        let conn = self.connection()?;
        Self::get_with(&conn, id)
    }

    /// Metadata for one session, without reading its event log.
    pub fn session_meta(&self, id: &str) -> Result<Option<SessionMeta>, String> {
        let conn = self.connection()?;
        Self::get_meta_with(&conn, id)
    }

    /// Whether a session is an ordinary chat or a hidden task-card run.
    pub fn session_kind(&self, id: &str) -> Result<Option<SessionKind>, String> {
        let conn = self.connection()?;
        conn.query_row("SELECT kind FROM sessions WHERE id = ?1", [id], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(|error| format!("Could not read the session kind: {error}"))?
        .map(|kind| SessionKind::parse(&kind))
        .transpose()
    }

    /// The newest plan version and whether it still needs review.
    pub fn plan_state(&self, id: &str) -> Result<PlanState, String> {
        let conn = self.connection()?;
        plan_state(&conn, id)
    }

    /// The newest plan payload, used by the confirmation command.
    pub fn latest_plan(&self, id: &str) -> Result<Option<PlanRecord>, String> {
        let conn = self.connection()?;
        latest_plan(&conn, id)
    }

    /// One UI page, ending just before `before_seq` when supplied.
    pub fn get_session_window(
        &self,
        id: &str,
        before_seq: Option<i64>,
        limit: usize,
    ) -> Result<Option<SessionWindow>, String> {
        let conn = self.connection()?;
        Self::get_window_with(&conn, id, before_seq, limit)
    }

    pub fn create_session(&self, id: &str, workspace: &str, now: i64) -> Result<Session, String> {
        let conn = self.connection()?;
        conn.execute(
            "INSERT INTO sessions (id, workspace, title, turns, created_at, updated_at) \
             VALUES (?1, ?2, '', 0, ?3, ?3)",
            params![id, workspace, now],
        )
        .map_err(|error| format!("Could not create the session: {error}"))?;
        Self::get_with(&conn, id)?.ok_or_else(|| "The new session disappeared.".to_string())
    }

    /// History rows for one workspace. Empty tabs stay out of the palette.
    pub fn list_sessions(&self, workspace: &str) -> Result<Vec<SessionSummary>, String> {
        let conn = self.connection()?;
        let mut statement = conn
            .prepare(
                "SELECT s.id, COALESCE(NULLIF(s.title, ''), json_extract(w.state, '$.waiting.turn.title'), ''), \
                        s.updated_at, s.turns FROM sessions s \
                 LEFT JOIN session_worktrees w ON w.session_id = s.id \
                 WHERE s.workspace = ?1 AND s.kind = 'chat' \
                    AND COALESCE(w.archived, 0) = 0 \
                    AND (s.turns > 0 OR json_type(w.state, '$.waiting') = 'object') \
                 ORDER BY s.updated_at DESC",
            )
            .map_err(|error| format!("Could not read session history: {error}"))?;
        let rows = statement
            .query_map([workspace], |row| {
                Ok(SessionSummary {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    updated_at: row.get(2)?,
                    turns: row.get::<_, i64>(3)?.max(0) as usize,
                })
            })
            .map_err(|error| format!("Could not read session history: {error}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Could not read session history: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::workspace::worktrees::SessionWorktree;

    #[test]
    fn session_kind_distinguishes_card_sessions() {
        let store = Store::in_memory().unwrap();
        store.create_session("chat", "/tmp/a", 1).unwrap();
        store.create_task_card_session("card", "/tmp/a", 2).unwrap();

        assert_eq!(store.session_kind("chat").unwrap(), Some(SessionKind::Chat));
        assert_eq!(
            store.session_kind("card").unwrap(),
            Some(SessionKind::TaskCard)
        );
        assert_eq!(store.session_kind("missing").unwrap(), None);
    }

    #[test]
    fn history_and_archive_hide_task_card_sessions() {
        let store = Store::in_memory().unwrap();
        store.create_session("chat", "/tmp/a", 1).unwrap();
        store.create_session("card", "/tmp/a", 2).unwrap();
        {
            let conn = store.connection().unwrap();
            conn.execute(
                "UPDATE sessions SET turns = 1, title = 'Chat' WHERE id = 'chat'",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE sessions SET turns = 1, title = 'Card', kind = 'task_card' \
                 WHERE id = 'card'",
                [],
            )
            .unwrap();
        }

        let listed = store
            .list_sessions("/tmp/a")
            .unwrap()
            .into_iter()
            .map(|session| session.id)
            .collect::<Vec<_>>();
        assert_eq!(listed, ["chat"]);

        let archived_state = SessionWorktree {
            archived: true,
            ..Default::default()
        };
        store.save_worktree("chat", &archived_state, None).unwrap();
        store.save_worktree("card", &archived_state, None).unwrap();
        let archived = store
            .archived_sessions(Path::new("/tmp/a"))
            .unwrap()
            .into_iter()
            .map(|session| session.id)
            .collect::<Vec<_>>();
        assert_eq!(archived, ["chat"]);
    }
}
