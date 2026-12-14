//! Headless session operations used by the terminal UI.
//!
//! The desktop frontend reaches the same state through window-bound Tauri
//! commands. The TUI owns one window label and polls the live view instead.

use std::path::Path;

use crate::SharedState;
use crate::store::{self, NewUserTurn};

#[cfg(test)]
use serde_json::json;

use super::input::{build_user_turn, session_title};
use super::mentions;
use super::run::start_headless_run;
use super::{SendMode, SessionSummary, SessionView};

/// Window label headless runs register under.
pub(crate) const WINDOW: &str = "tui";

/// Create a new chat session for `workspace`.
pub(crate) fn create_session(state: &SharedState, workspace: &Path) -> Result<SessionView, String> {
    let id = state.next_id();
    let now = store::now_ms();
    let session = state
        .chat
        .store
        .create_session(&id, &workspace.to_string_lossy(), now)?;
    Ok(super::transcript::view_from_session(session, false))
}

/// Send one prompt: steer a running turn, or start a new one.
pub(crate) fn send(
    state: &SharedState,
    session_id: &str,
    text: &str,
) -> Result<SessionView, String> {
    if !state.chat.has_live_run(session_id) && state.chat.store.has_running_run(session_id)? {
        return Err(
            "This chat is running in another Oaklet process. Finish it there, or start another chat."
                .into(),
        );
    }
    let meta = state
        .chat
        .store
        .session_meta(session_id)?
        .ok_or_else(|| "This session no longer exists.".to_string())?;
    let (message, display, attachment_names) =
        build_user_turn(text, &[], &state.spill_root, session_id)?;
    let title = if meta.turns == 0 {
        let title = session_title(&mentions::strip(text), &attachment_names);
        (!title.is_empty()).then_some(title)
    } else {
        None
    };
    let turn = NewUserTurn {
        message,
        display: Some(display),
        title,
    };
    match state.chat.enqueue_input(
        session_id,
        WINDOW,
        SendMode::Steer,
        state.next_id(),
        turn,
        |_| {},
    )? {
        Ok(view) => Ok(view),
        Err(turn) => {
            let config = config_for(state, session_id)?;
            start_headless_run(state, session_id, config, turn)
        }
    }
}

/// The session's latest view: live rows while a run works, stored rows after.
pub(crate) fn view(state: &SharedState, session_id: &str) -> Result<SessionView, String> {
    if let Some(view) = state.chat.live_view(session_id) {
        return Ok(view);
    }
    let window = state
        .chat
        .store
        .get_session_window(session_id, None, store::PAGE_EVENTS)?
        .ok_or_else(|| "This session no longer exists.".to_string())?;
    Ok(state.chat.view(window))
}

/// Stored sessions for one workspace, newest first.
pub(crate) fn sessions(
    state: &SharedState,
    workspace: &Path,
) -> Result<Vec<SessionSummary>, String> {
    let rows = state
        .chat
        .store
        .list_sessions(&workspace.to_string_lossy())?;
    Ok(state.chat.summaries(rows))
}

/// Cancel this session's run, if any.
pub(crate) fn stop(state: &SharedState, session_id: &str) -> bool {
    state
        .chat
        .live()
        .stop_session(session_id, WINDOW, false, None, || true)
        .is_some()
}

/// Whether this session has a live run.
pub(crate) fn running(state: &SharedState, session_id: &str) -> bool {
    state.chat.has_live_run(session_id)
}

fn config_for(state: &SharedState, session_id: &str) -> Result<crate::AppConfig, String> {
    let mut config = state
        .config
        .lock()
        .map_err(|_| "Agent state is unavailable.".to_string())?
        .clone();
    let meta = state
        .chat
        .store
        .session_meta(session_id)?
        .ok_or_else(|| "This session no longer exists.".to_string())?;
    config.workspace = state
        .chat
        .store
        .worktree_directory(session_id, &meta.workspace)?;
    if !Path::new(&config.workspace).is_dir() {
        return Err(format!("Workspace is unavailable: {}", config.workspace));
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn sends_and_finishes_a_headless_turn() {
        let (base_url, server) = crate::chat::test_support::sse_server(&[
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        let (state, store, root) = crate::chat::test_support::state(crate::AppConfig {
            base_url,
            model: "test-model".into(),
            workspace: String::new(),
            ..crate::AppConfig::default()
        });
        let workspace = root.to_string_lossy().into_owned();
        {
            let mut config = state.config.lock().unwrap();
            config.workspace = workspace.clone();
        }
        store.create_session("s", &workspace, 1).unwrap();
        let view = send(&state, "s", "hi").unwrap();
        assert!(view.running);

        let deadline = Instant::now() + Duration::from_secs(10);
        let view = tauri::async_runtime::block_on(async {
            loop {
                let view = super::view(&state, "s").unwrap();
                if !view.running {
                    break view;
                }
                assert!(
                    Instant::now() < deadline,
                    "the headless turn did not finish"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        let text: String = view
            .items
            .iter()
            .filter(|item| item.get("kind").and_then(|kind| kind.as_str()) == Some("assistant"))
            .filter_map(|item| item.get("text").and_then(|text| text.as_str()))
            .collect();
        assert_eq!(text, "hello world");
        assert_eq!(view.turns, 1);

        // A run left running by another process blocks a second writer.
        store
            .begin_run(
                "s",
                "other",
                &NewUserTurn {
                    message: json!({"role":"user","content":"other"}),
                    display: None,
                    title: None,
                },
                store::now_ms(),
            )
            .unwrap();
        let error = match send(&state, "s", "again") {
            Ok(_) => panic!("a concurrent run must be refused"),
            Err(error) => error,
        };
        assert!(error.contains("another Oaklet process"));

        server.join().unwrap();
        std::fs::remove_dir_all(root).ok();
    }
}
