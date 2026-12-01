use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{State, WebviewWindow};

use super::{Event, TerminalSession, spawn};
use crate::SharedState;

#[tauri::command]
pub(crate) fn terminal_open(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    id: String,
    cols: u16,
    rows: u16,
    workspace: Option<String>,
    output: Channel<InvokeResponseBody>,
) -> Result<(), String> {
    let workspace =
        crate::chat::worktree::view_directory(&state, window.label(), workspace.as_deref())?;

    let mut sessions = state
        .terminal
        .lock()
        .map_err(|_| "Terminal state is unavailable.".to_string())?;
    let (session, events) = spawn(&workspace, cols, rows)?;
    let output_flow = session.output_flow.clone();
    sessions.insert(
        id.clone(),
        TerminalSession {
            session,
            window: window.label().to_owned(),
        },
    );
    drop(sessions);

    let shared = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        while let Ok(event) = events.recv() {
            match event {
                Event::Output(data) => {
                    if output_flow.reserve(data.len()).is_none() {
                        break;
                    }
                    if output.send(InvokeResponseBody::Raw(data)).is_err() {
                        break;
                    }
                }
                Event::Exit { code } => {
                    // The same channel orders the exit after the last output bytes.
                    let exit = serde_json::json!({ "code": code }).to_string();
                    let _ = output.send(InvokeResponseBody::Json(exit));
                    break;
                }
            }
        }
        if let Ok(mut sessions) = shared.terminal.lock() {
            sessions.remove(&id);
        }
    });
    Ok(())
}

#[tauri::command]
pub(crate) fn terminal_ack(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    id: String,
    sequence: u64,
) {
    if let Ok(sessions) = state.terminal.lock()
        && let Some(session) = sessions.get(&id)
        && session.window == window.label()
    {
        session.session.output_flow.acknowledge(sequence);
    }
}

#[tauri::command]
pub(crate) fn terminal_write(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    id: String,
    data: String,
) -> Result<(), String> {
    let mut sessions = state
        .terminal
        .lock()
        .map_err(|_| "Terminal state is unavailable.".to_string())?;
    let Some(session) = sessions.get_mut(&id) else {
        return Ok(());
    };
    if session.window != window.label() {
        return Ok(());
    }
    session.session.write(data.as_bytes())
}

#[tauri::command]
pub(crate) fn terminal_resize(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let sessions = state
        .terminal
        .lock()
        .map_err(|_| "Terminal state is unavailable.".to_string())?;
    if let Some(session) = sessions.get(&id)
        && session.window == window.label()
    {
        session.session.resize(cols, rows)?;
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn terminal_close(window: WebviewWindow, state: State<'_, SharedState>, id: String) {
    if let Ok(mut sessions) = state.terminal.lock()
        && sessions
            .get(&id)
            .is_some_and(|session| session.window == window.label())
    {
        sessions.remove(&id);
    }
}
