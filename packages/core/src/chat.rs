//! Sessions and runs: the backend owns the conversation, the UI renders it.
//!
//! Commands in this module are the only way the frontend reads or changes chat
//! state. A live run keeps its authoritative [`SessionView`] in memory, so a
//! second client can hydrate through `session_get` while tokens are streaming;
//! the user turn is appended when the run starts and the rest when it ends.

pub(crate) mod commands;
pub(crate) mod headless;
mod input;
mod manual_compaction;
mod mentions;
mod notices;
mod run;
mod transcript;
pub(crate) mod worktree;

pub use input::IncomingAttachment;
pub use notices::JobNotice;
pub(crate) use notices::{job_settled, job_settled_headless};
pub use run::RunContext;
pub(crate) use run::include_card_steers;
#[cfg(test)]
pub(crate) use run::settle_on_panic;
pub(crate) use run::start_task_run;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter};

use crate::AppState;
use crate::store::{self, ContextUsage, RunEnd, StepUsage, Store};
use crate::tools::{Cancel, CancelHandle};
use transcript::{user_item, view_from_window};

const INTERRUPTED_NOTICE: &str = "The app closed while this run was working. \
    Send another message to continue.";
/// Messages one running turn may hold before it starts rejecting new ones.
const MAX_PENDING: usize = 16;

/// Where a message sent while a run is active belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InputMode {
    /// Join the current turn at its next step boundary.
    Steer,
    /// Start a later turn once the current one ends.
    Queue,
}

/// How the composer asks `session_send` to deliver a message.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SendMode {
    Normal,
    Steer,
    Queue,
}

impl SendMode {
    fn with_mentions(self, text: &str) -> Self {
        if mentions::has(text, "queue") {
            Self::Queue
        } else {
            self
        }
    }

    fn input_mode(self) -> Option<InputMode> {
        match self {
            SendMode::Normal => None,
            SendMode::Steer => Some(InputMode::Steer),
            SendMode::Queue => Some(InputMode::Queue),
        }
    }
}

/// A user message waiting for the running turn to reach a step boundary.
pub(crate) struct PendingInput {
    pub id: String,
    pub mode: InputMode,
    pub message: Value,
    pub display: Value,
    /// Creation time, retained for the durable queue planned for P2.
    #[allow(dead_code)]
    pub created_at: i64,
}

/// The pending row a client renders; model-facing content stays in Rust.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingInputView {
    pub id: String,
    pub mode: InputMode,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Value>,
}

/// One window of what the UI needs to render a conversation. Model-facing
/// `messages` stay in Rust so long base64 image history never crosses IPC on
/// every turn.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub id: String,
    pub workspace: String,
    pub title: String,
    pub updated_at: i64,
    pub turns: usize,
    pub items: Vec<Value>,
    /// Messages sent while this session's run was busy, in arrival order.
    pub pending: Vec<PendingInputView>,
    pub pending_revision: u64,
    /// Seq of the oldest event in this window, or `None` for an empty session.
    pub first_seq: Option<i64>,
    /// Whether older events exist before `first_seq`.
    pub has_more: bool,
    pub context: Option<ContextUsage>,
    /// Newest model request; the composer shows its cache share on reopen.
    pub last_usage: Option<StepUsage>,
    /// Output tokens per second for the current or latest model request.
    pub tokens_per_second: Option<f64>,
    pub running: bool,
    pub blocked: bool,
    pub compacting: bool,
    pub active_run_id: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at: i64,
    pub turns: usize,
    pub running: bool,
    pub blocked: bool,
    pub compacting: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendResult {
    pub session: SessionView,
    /// True when the turn was queued on an existing run instead of starting one.
    pub queued: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactResult {
    pub session: SessionView,
    pub before: usize,
    pub after: usize,
    pub compacted: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Tone {
    Error,
    Muted,
}

/// Live sessions and runs. One lock keeps the "is this session busy?" checks
/// and the run registration atomic across clients.
#[derive(Default)]
struct ChatLive {
    runs: HashMap<String, RunHandle>,
    compacting: HashMap<String, SessionOperation>,
    confirming: HashMap<String, SessionOperation>,
    /// Chats whose queue decomposition is still running. The handle cancels
    /// the planning request without touching an active chat run.
    pushing: HashMap<String, CancelHandle>,
    closing: HashSet<String>,
    unsaved: HashMap<String, (String, Arc<RunEnd>)>,
    /// Job notices waiting for a busy session's next step.
    notices: HashMap<String, Vec<JobNotice>>,
    /// User messages waiting for a busy session's next step or next turn.
    pending: HashMap<String, Vec<PendingInput>>,
    /// Orders queue snapshots across events and command responses.
    pending_revision: u64,
    /// Wakes opened by job notices since the session's last user message.
    wakes: HashMap<String, u32>,
    /// Sessions that must wait for user input before job notices can wake them.
    paused_job_wakes: HashSet<String>,
}

impl ChatLive {
    fn clear_pending(&mut self, session_id: &str) {
        if self
            .pending
            .remove(session_id)
            .is_some_and(|queue| !queue.is_empty())
        {
            self.pending_revision += 1;
        }
    }

    fn sync_pending(&self, view: &mut SessionView) {
        view.pending_revision = self.pending_revision;
        view.pending = self
            .pending
            .get(&view.id)
            .map_or_else(Vec::new, |queue| pending_views(queue));
    }

    fn check_plan_confirmation(
        &self,
        session_id: &str,
        window: &str,
        cancel: &crate::tools::Cancel,
    ) -> Result<(), String> {
        if cancel.is_cancelled() {
            return Err("Stopped.".into());
        }
        if self
            .confirming
            .get(session_id)
            .is_none_or(|handle| handle.window != window)
        {
            return Err("This plan confirmation is no longer active.".into());
        }
        Ok(())
    }

    fn stop_session(
        &mut self,
        session_id: &str,
        window: &str,
        send_pending: bool,
        expected_run_id: Option<&str>,
        owns_idle_session: impl FnOnce() -> bool,
    ) -> Option<String> {
        let run = self
            .runs
            .iter_mut()
            .find(|(_, handle)| handle.session_id == session_id);
        let operations = [
            self.compacting.get(session_id),
            self.confirming.get(session_id),
        ];
        if expected_run_id
            .is_some_and(|expected| run.as_ref().is_none_or(|(id, _)| id.as_str() != expected))
            || run
                .as_ref()
                .is_some_and(|(_, handle)| handle.window != window)
            || operations
                .iter()
                .flatten()
                .any(|handle| handle.window != window)
        {
            return None;
        }
        if run.is_none() && operations.iter().all(Option::is_none) && !owns_idle_session() {
            return None;
        }

        self.paused_job_wakes.insert(session_id.to_string());
        for handle in operations.into_iter().flatten() {
            handle.cancel();
        }
        let send_pending = send_pending
            && run.is_some()
            && !self.closing.contains(window)
            && self
                .pending
                .get(session_id)
                .is_some_and(|queue| !queue.is_empty());
        let run_id = run.map(|(id, handle)| {
            handle.send_pending_on_stop = send_pending;
            if let Some(input) = &mut handle.card_input {
                input.open = false;
            }
            handle.cancel.cancel();
            id.clone()
        });
        if !send_pending {
            self.clear_pending(session_id);
            if let Some(handle) = run_id.as_ref().and_then(|id| self.runs.get(id)) {
                self.sync_pending(&mut handle.view());
            }
        }
        run_id
    }

    fn operations(&self) -> impl Iterator<Item = &SessionOperation> {
        self.compacting.values().chain(self.confirming.values())
    }
}

struct PlanConfirmation<'a> {
    chat: &'a ChatState,
    session_id: &'a str,
}

impl Drop for PlanConfirmation<'_> {
    fn drop(&mut self) {
        self.chat.live().confirming.remove(self.session_id);
    }
}

struct RunHandle {
    session_id: String,
    window: String,
    cancel: CancelHandle,
    send_pending_on_stop: bool,
    card_input: Option<CardInput>,
    view: Arc<Mutex<SessionView>>,
}

struct CardInput {
    open: bool,
    presented_through: i64,
}

fn emit_recorded(app: &AppHandle, window: &str, session: &str, item: Value) {
    let _ = app.emit_to(
        window,
        "agent:recorded",
        json!({"sessionId": session, "item": item}),
    );
}

struct SessionOperation {
    window: String,
    cancel: CancelHandle,
}

impl SessionOperation {
    fn cancel(&self) {
        self.cancel.cancel();
    }
}

impl RunHandle {
    fn view(&self) -> MutexGuard<'_, SessionView> {
        self.view
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

pub struct ChatState {
    store: Store,
    live: Mutex<ChatLive>,
}

impl ChatState {
    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self {
            store: Store::in_memory().expect("in-memory session store"),
            live: Mutex::new(ChatLive::default()),
        }
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        Self::from_store(Store::open(path)?)
    }

    /// Open the store without interrupting runs owned by another process.
    ///
    /// The TUI shares the desktop database; recovering stale runs on launch
    /// would mark a live desktop reply as interrupted.
    pub(crate) fn open_shared(path: &Path) -> Result<Self, String> {
        Ok(Self {
            store: Store::open(path)?,
            live: Mutex::new(ChatLive::default()),
        })
    }

    pub(crate) fn from_store(store: Store) -> Result<Self, String> {
        let recovered = store.interrupt_stale_runs(
            store::now_ms(),
            &json!({ "role": "notice", "tone": Tone::Error, "text": INTERRUPTED_NOTICE }),
        )?;
        if recovered > 0 {
            crate::shared::log::key(format_args!(
                "[oaklet] marked {recovered} interrupted run(s)"
            ));
        }
        Ok(Self {
            store,
            live: Mutex::new(ChatLive::default()),
        })
    }

    fn live(&self) -> MutexGuard<'_, ChatLive> {
        self.live
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    pub fn any_busy(&self) -> bool {
        let live = self.live();
        !live.runs.is_empty() || live.operations().next().is_some()
    }

    /// Refuse a queue push while this session is producing or reviewing work.
    #[cfg(test)]
    pub(crate) fn ensure_can_push(&self, session_id: &str) -> Result<(), String> {
        let live = self.live();
        if live.runs.values().any(|run| run.session_id == session_id) {
            return Err("Wait for the current reply to finish before using /task.".into());
        }
        if live.compacting.contains_key(session_id) {
            return Err("Wait for compaction to finish before using /task.".into());
        }
        if live.confirming.contains_key(session_id) {
            return Err("Wait for plan confirmation to finish before using /task.".into());
        }
        Ok(())
    }

    /// Reserve a queue push before decomposition starts.
    ///
    /// The reservation keeps the chat from being pushed twice while the
    /// planner is already working, and gives the composer a cancel handle.
    pub(crate) fn begin_push(&self, session_id: &str) -> Result<Cancel, String> {
        let mut live = self.live();
        if live.pushing.contains_key(session_id) {
            return Err("A task is already being prepared for this chat.".into());
        }
        if live.runs.values().any(|run| run.session_id == session_id) {
            return Err("Wait for the current reply to finish before using /task.".into());
        }
        if live.compacting.contains_key(session_id) {
            return Err("Wait for compaction to finish before using /task.".into());
        }
        if live.confirming.contains_key(session_id) {
            return Err("Wait for plan confirmation to finish before using /task.".into());
        }
        let (handle, cancel) = CancelHandle::new();
        live.pushing.insert(session_id.to_string(), handle);
        Ok(cancel)
    }

    /// Release a push reservation after the planner settles or is cancelled.
    pub(crate) fn finish_push(&self, session_id: &str) {
        self.live().pushing.remove(session_id);
    }

    /// Ask the background planner for this chat to stop, if it is still running.
    pub(crate) fn cancel_push(&self, session_id: &str) -> bool {
        let live = self.live();
        let Some(handle) = live.pushing.get(session_id) else {
            return false;
        };
        handle.cancel();
        true
    }

    fn reserve_plan_confirmation<'a>(
        &'a self,
        session_id: &'a str,
        window: &str,
        cancel: CancelHandle,
    ) -> Result<PlanConfirmation<'a>, String> {
        let mut live = self.live();
        if live.closing.contains(window)
            || live.confirming.contains_key(session_id)
            || live.compacting.contains_key(session_id)
            || live.runs.values().any(|run| run.session_id == session_id)
        {
            return Err("This chat is already working or its window is closing.".into());
        }
        live.confirming.insert(
            session_id.to_string(),
            SessionOperation {
                window: window.to_string(),
                cancel,
            },
        );
        Ok(PlanConfirmation {
            chat: self,
            session_id,
        })
    }

    /// Take the job notices queued while a run of this session was busy.
    pub fn take_notices(&self, session_id: &str) -> Vec<JobNotice> {
        self.live().notices.remove(session_id).unwrap_or_default()
    }

    fn send_card_steer(
        &self,
        session: &str,
        window: &str,
        text: &str,
        mut turn: store::NewUserTurn,
    ) -> Result<(SessionView, Value), String> {
        let live = self.live();
        let run = live.runs.iter().find(|(_, run)| run.session_id == session);
        crate::tasks::guard_card_send(&self.store, session, text, run.is_some())?;
        let (id, run) = run.ok_or(crate::tasks::CARD_FINISHED)?;
        if run.window != window {
            return Err("This card is running in another window.".into());
        }
        if live.closing.contains(window) || !run.card_input.as_ref().is_some_and(|input| input.open)
        {
            return Err("This card is finishing and cannot accept more input.".into());
        }
        let mut display = turn.display.take().unwrap_or_else(|| json!({"text": text}));
        display["steer"] = json!(true);
        display["cardSteer"] = json!(true);
        display["runId"] = json!(id);
        let mut item = user_item(text, Some(&display));
        turn.display = Some(display);
        let seq = self.store.append_card_steer(session, turn)?;
        item["seq"] = json!(seq);
        let mut view = run.view();
        view.items.push(item.clone());
        Ok((view.clone(), item))
    }

    /// Queue a message for a busy session. Returns the turn unchanged when the
    /// session went idle, so the caller can start a normal run instead.
    pub(crate) fn enqueue_input<F>(
        &self,
        session_id: &str,
        window: &str,
        mode: SendMode,
        id: String,
        turn: store::NewUserTurn,
        emit: F,
    ) -> Result<Result<SessionView, store::NewUserTurn>, String>
    where
        F: FnOnce(&SessionView),
    {
        let mut live = self.live();
        let run = live
            .runs
            .iter()
            .find(|(_, handle)| handle.session_id == session_id)
            .map(|(_, handle)| (handle.window.clone(), handle.view.clone()));
        let compacting = live
            .compacting
            .get(session_id)
            .map(|handle| handle.window.clone());
        let Some(busy_window) = run
            .as_ref()
            .map(|(window, _)| window.as_str())
            .or(compacting.as_deref())
        else {
            return Ok(Err(turn));
        };
        if busy_window != window {
            return Err("This chat is running in another window.".into());
        }
        let Some(mode) = mode
            .input_mode()
            .or(compacting.is_some().then_some(InputMode::Steer))
        else {
            return Ok(Err(turn));
        };
        if live.closing.contains(window) {
            return Err("This window is closing or has an unsaved reply. \
                 Retry closing it to save the chat."
                .into());
        }
        let pending = live.pending.entry(session_id.to_string()).or_default();
        if pending.len() >= MAX_PENDING {
            return Err(format!(
                "At most {MAX_PENDING} messages can wait for this turn. Let the agent catch up."
            ));
        }
        let display = turn.display.unwrap_or_else(|| json!({ "text": "" }));
        pending.push(PendingInput {
            id,
            mode,
            message: turn.message,
            display,
            created_at: store::now_ms(),
        });
        live.pending_revision += 1;
        // A new user message ends the current chain of job wakes.
        live.wakes.remove(session_id);
        let Some((_, view)) = run else {
            let window = self
                .store
                .get_session_window(session_id, None, store::PAGE_EVENTS)?
                .ok_or_else(|| "This session no longer exists.".to_string())?;
            let view = Self::view_locked(&live, window);
            emit(&view);
            return Ok(Ok(view));
        };
        let mut view = view.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        live.sync_pending(&mut view);
        emit(&view);
        Ok(Ok(view.clone()))
    }

    fn remove_pending(&self, session_id: &str, pending_id: &str) -> bool {
        let mut live = self.live();
        let Some(queue) = live.pending.get_mut(session_id) else {
            return false;
        };
        let Some(index) = queue.iter().position(|input| input.id == pending_id) else {
            return false;
        };
        queue.remove(index);
        if queue.is_empty() {
            live.pending.remove(session_id);
        }
        live.pending_revision += 1;
        if let Some(run) = live.runs.values().find(|run| run.session_id == session_id) {
            live.sync_pending(&mut run.view());
        }
        true
    }

    /// Take every steer message queued for this session's next step.
    pub(crate) fn take_steer_inputs<F>(
        &self,
        session_id: &str,
        emit: F,
    ) -> (Vec<PendingInput>, Vec<PendingInputView>)
    where
        F: FnOnce(&[Value], &[PendingInputView], u64),
    {
        let mut live = self.live();
        let run = live
            .runs
            .values()
            .find(|handle| handle.session_id == session_id);
        let send_pending_on_stop = run.is_some_and(|handle| handle.send_pending_on_stop);
        let view = run.map(|handle| handle.view.clone());
        let Some(queue) = live.pending.get_mut(session_id) else {
            return (Vec::new(), Vec::new());
        };
        if send_pending_on_stop {
            return (Vec::new(), pending_views(queue));
        }
        let mut taken = Vec::new();
        let mut remaining = Vec::new();
        for input in queue.drain(..) {
            if input.mode == InputMode::Steer {
                taken.push(input);
            } else {
                remaining.push(input);
            }
        }
        *queue = remaining;
        let views = pending_views(queue);
        if taken.is_empty() {
            return (taken, views);
        }
        live.pending_revision += 1;
        let mut items = Vec::new();
        if let Some(view) = view {
            let mut view = view.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            for input in &taken {
                let text = input
                    .display
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let item = user_item(text, Some(&input.display));
                view.items.push(item.clone());
                items.push(item);
            }
            view.pending = views.clone();
            view.pending_revision = live.pending_revision;
        }
        emit(&items, &views, live.pending_revision);
        (taken, views)
    }

    pub(crate) fn has_pending_steer(&self, session_id: &str) -> bool {
        self.live()
            .pending
            .get(session_id)
            .is_some_and(|pending| pending.iter().any(|input| input.mode == InputMode::Steer))
    }

    pub(crate) fn pending_views(&self, session_id: &str) -> Vec<PendingInputView> {
        let live = self.live();
        live.pending
            .get(session_id)
            .map(|pending| pending_views(pending))
            .unwrap_or_default()
    }

    /// True while any chat in this window is still producing a turn.
    pub fn window_busy(&self, window: &str) -> bool {
        let live = self.live();
        live.runs.values().any(|run| run.window == window)
            || live.operations().any(|handle| handle.window == window)
    }

    /// Wait for cancelled work to finish saving, retrying any earlier failed writes.
    pub async fn drain(&self, window: Option<&str>) -> Result<(), String> {
        loop {
            let busy = {
                let live = self.live();
                live.runs
                    .values()
                    .any(|run| window.is_none_or(|label| run.window == label))
                    || live
                        .operations()
                        .any(|handle| window.is_none_or(|label| handle.window == label))
            };
            if !busy {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let unsaved: Vec<_> = self
            .live()
            .unsaved
            .iter()
            .filter(|(_, (label, _))| window.is_none_or(|window| label == window))
            .map(|(id, (_, end))| (id.clone(), end.clone()))
            .collect();
        for (id, end) in unsaved {
            let store = self.store.clone();
            tauri::async_runtime::spawn_blocking(move || store.finish_run(&end))
                .await
                .map_err(|error| format!("Could not save the chat: {error}"))??;
            self.live().unsaved.remove(&id);
        }
        Ok(())
    }

    fn view(&self, window: store::SessionWindow) -> SessionView {
        let live = self.live();
        Self::view_locked(&live, window)
    }

    fn view_locked(live: &ChatLive, window: store::SessionWindow) -> SessionView {
        let compacting = live.compacting.contains_key(&window.id);
        let mut view = view_from_window(window, compacting);
        live.sync_pending(&mut view);
        view
    }

    fn live_view(&self, session_id: &str) -> Option<SessionView> {
        let live = self.live();
        let handle = live
            .runs
            .values()
            .find(|run| run.session_id == session_id)?;
        Some(handle.view().clone())
    }

    pub(crate) fn has_live_run(&self, session_id: &str) -> bool {
        self.live()
            .runs
            .values()
            .any(|run| run.session_id == session_id)
    }

    fn summaries(&self, rows: Vec<store::SessionSummary>) -> Vec<SessionSummary> {
        let live = self.live();
        let mut active: HashMap<&str, bool> = HashMap::new();
        for handle in live.runs.values() {
            let blocked = handle.view().blocked;
            active.insert(handle.session_id.as_str(), blocked);
        }

        rows.into_iter()
            .map(|row| {
                let blocked = active.get(row.id.as_str()).copied();
                let compacting = live.compacting.contains_key(&row.id);
                SessionSummary {
                    id: row.id,
                    title: row.title,
                    updated_at: row.updated_at,
                    turns: row.turns,
                    running: blocked.is_some(),
                    blocked: blocked.unwrap_or(false),
                    compacting,
                }
            })
            .collect()
    }
}

fn pending_views(inputs: &[PendingInput]) -> Vec<PendingInputView> {
    inputs.iter().map(pending_view).collect()
}

fn pending_view(input: &PendingInput) -> PendingInputView {
    PendingInputView {
        id: input.id.clone(),
        mode: input.mode,
        text: input
            .display
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        attachments: input
            .display
            .get("attachments")
            .filter(|value| value.as_array().is_some_and(|list| !list.is_empty()))
            .cloned(),
    }
}

/// Cancel every live run, for a workspace switch or app exit.
pub fn stop_all(state: &AppState) {
    let run_ids: Vec<String> = {
        let mut live = state.chat.live();
        let run_ids = live
            .runs
            .iter_mut()
            .map(|(run_id, handle)| {
                handle.send_pending_on_stop = false;
                handle.cancel.cancel();
                run_id.clone()
            })
            .collect::<Vec<_>>();
        for handle in live.operations() {
            handle.cancel();
        }
        run_ids
    };
    for run_id in run_ids {
        resolve_approvals(state, &run_id);
    }
}

/// Cancel every live run and compaction owned by one window.
pub fn stop_window(state: &AppState, label: &str) {
    let run_ids = {
        let mut live = state.chat.live();
        live.closing.insert(label.to_string());
        let run_ids: Vec<String> = live
            .runs
            .iter()
            .filter(|(_, handle)| handle.window == label)
            .map(|(run_id, handle)| {
                handle.cancel.cancel();
                run_id.clone()
            })
            .collect();
        for handle in live.operations().filter(|handle| handle.window == label) {
            handle.cancel();
        }
        run_ids
    };
    for run_id in run_ids {
        resolve_approvals(state, &run_id);
    }
}

/// Cancel the current card or pause the queue if it is between card runs.
pub(crate) fn stop_task_now(
    state: &AppState,
    window: &str,
    workspace: &str,
    task_id: &str,
) -> Result<store::TaskView, String> {
    let store = state.chat.store();
    let (run_ids, paused) = {
        // Order the pause with card-run registration and the finishing run's
        // cancellation check. A claimed next card might not yet have a run.
        let mut live = state.chat.live();
        let task = store
            .task(workspace, task_id)?
            .ok_or_else(|| "Task not found in this workspace.".to_string())?;
        if task.status != store::TaskStatus::Running {
            return Err("Only running tasks can be stopped.".into());
        }
        let mut run_ids = Vec::new();
        let mut active_card_cancelled = false;
        for step in &task.steps {
            if let Some(session_id) = &step.session_id
                && let Some(run_id) = live.stop_session(session_id, window, false, None, || false)
            {
                active_card_cancelled |= step.status == store::TaskStepStatus::Running;
                run_ids.push(run_id);
            }
        }
        let paused = if active_card_cancelled {
            // Let an in-flight tool finish recording its result before pausing.
            Ok(())
        } else {
            store.settle_task(
                task_id,
                store::TaskStatus::Paused,
                Some("Stopped."),
                store::now_ms(),
            )
        };
        (run_ids, paused)
    };
    for run_id in run_ids {
        resolve_approvals(state, &run_id);
    }
    paused?;
    store
        .task(workspace, task_id)?
        .ok_or_else(|| "This task no longer exists.".to_string())
}

fn resolve_approvals(state: &AppState, run_id: &str) {
    let mut approvals = match state.approvals.lock() {
        Ok(approvals) => approvals,
        Err(_) => return,
    };
    let ids: Vec<String> = approvals
        .iter()
        .filter(|(_, pending)| pending.run_id == run_id)
        .map(|(id, _)| id.clone())
        .collect();
    for id in ids {
        if let Some(pending) = approvals.remove(&id) {
            let _ = pending.sender.send(false);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;
