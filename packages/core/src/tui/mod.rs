//! Interactive terminal surface for Oaklet: one session, a scrolling
//! transcript, a composer and a status footer, driven in-process by the same
//! agent and store the desktop app uses.
//!
//! The wheel scrolls the transcript, so the terminal reports mouse events and
//! holding Shift hands the drag back to the terminal's own selection. Apple's
//! Terminal.app has no such modifier, so it starts with the mouse left to the
//! terminal; `/mouse` switches either way at runtime.

mod render;

use std::collections::HashSet;
use std::io::{self, IsTerminal, Stdout};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, KeyboardEnhancementFlags, MouseEventKind, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};

use crate::agent::approval;
use crate::app::windows::WindowRegistry;
use crate::chat::{self, SessionSummary, SessionView};
use crate::shared::{http, paths};
use crate::{AppState, SharedState, chat::headless};

/// How often the view and the approval map are polled while the TUI runs.
const POLL: Duration = Duration::from_millis(60);
/// A transient footer message stays visible this long.
const NOTICE_TTL: Duration = Duration::from_secs(8);
/// How long the published throughput holds before it follows a new sample.
const RATE_SETTLE: Duration = Duration::from_millis(900);
/// Whether the terminal accepted modifier reporting, so exit can pop it.
static ENHANCED_KEYS: AtomicBool = AtomicBool::new(false);

/// Run the terminal UI against `directory`.
pub fn run(directory: PathBuf) -> Result<(), String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("oak-tui needs an interactive terminal.".into());
    }
    let workspace = canonical_workspace(&directory)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("Could not start the agent runtime: {error}"))?;
    tauri::async_runtime::set(runtime.handle().clone());
    let _guard = runtime.enter();

    let backend = Backend::open(workspace)?;
    let log_dir = paths::app_data_dir();
    crate::shared::log::init(log_dir.join("oaklet.log"));
    crate::shared::log::set_console(false);
    let mut app = Tui::new(backend);

    let restore = || {
        let _ = disable_raw_mode();
        if ENHANCED_KEYS.swap(false, Ordering::Relaxed) {
            let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = execute!(
            io::stdout(),
            LeaveAlternateScreen,
            DisableMouseCapture,
            ratatui::crossterm::cursor::Show
        );
    };
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));

    let result = (|| -> Result<(), String> {
        enable_raw_mode().map_err(|error| error.to_string())?;
        execute!(io::stdout(), EnterAlternateScreen).map_err(|error| error.to_string())?;
        enable_modified_keys();
        app.sync_mouse();
        let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))
            .map_err(|error| error.to_string())?;
        let outcome = app.event_loop(&mut terminal);
        restore();
        let _ = terminal.show_cursor();
        outcome
    })();
    restore();
    result
}

/// Ask the terminal to report modified keys separately, so Cmd+Enter and
/// Shift+Enter can be told apart from Enter. Terminals without the protocol
/// ignore the request and keep sending plain Enter.
fn enable_modified_keys() {
    if !matches!(supports_keyboard_enhancement(), Ok(true)) {
        return;
    }
    if execute!(
        io::stdout(),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
    .is_ok()
    {
        ENHANCED_KEYS.store(true, Ordering::Relaxed);
    }
}

/// Terminals that cannot hand a drag back with a modifier key keep the mouse
/// for themselves, so text can still be selected and copied there.
fn default_mouse() -> bool {
    !matches!(
        std::env::var("TERM_PROGRAM").as_deref(),
        Ok("Apple_Terminal")
    )
}

fn canonical_workspace(directory: &Path) -> Result<PathBuf, String> {
    let path = directory
        .canonicalize()
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    if !path.is_dir() {
        return Err(format!("Not a directory: {}", directory.display()));
    }
    if path.to_str().is_none() {
        return Err("Workspace path must be valid Unicode.".into());
    }
    Ok(path)
}

/// One headless session and the state shared with the agent runtime.
pub(crate) struct Backend {
    state: SharedState,
    session_id: String,
    workspace: PathBuf,
}

impl Backend {
    fn open(workspace: PathBuf) -> Result<Self, String> {
        Self::open_at(workspace, &paths::app_config_dir(), &paths::app_data_dir())
    }

    fn open_at(workspace: PathBuf, config_dir: &Path, data_dir: &Path) -> Result<Self, String> {
        let config_path = config_dir.join("config.json");
        let mut config = crate::app::config::read_config(&config_path).unwrap_or_default();
        if config.api_key.trim().is_empty() {
            return Err(format!(
                "No model API key is configured. Open Oaklet → Settings → Model, save a key, then retry.\nSettings file: {}",
                config_path.display()
            ));
        }
        config.workspace = workspace.to_string_lossy().into_owned();
        http::set_proxy_mode(config.proxy_mode);

        std::fs::create_dir_all(data_dir)
            .map_err(|error| format!("Could not create {}: {error}", data_dir.display()))?;
        let spill_root = data_dir.join("spill");
        let chat = chat::ChatState::open_shared(&data_dir.join("oaklet.db"))
            .map_err(|error| format!("Could not open the session database: {error}"))?;
        let command_allow_all = if config.allow_all_commands {
            HashSet::from([workspace.clone()])
        } else {
            HashSet::new()
        };
        let mut windows = WindowRegistry::default();
        windows.register(headless::WINDOW.into(), workspace.clone())?;
        let state = Arc::new(AppState {
            exit: Mutex::new(crate::app::shutdown::ExitState::Running),
            config: Mutex::new(config),
            config_path,
            config_write: Mutex::new(()),
            windows: Mutex::new(windows),
            spill_root,
            approvals: Mutex::new(Default::default()),
            chat,
            task_operations: Default::default(),
            command_allow_all: Mutex::new(command_allow_all),
            terminal: Mutex::new(Default::default()),
            jobs: Arc::new(crate::tools::jobs::JobRegistry::new()),
            architecture: Mutex::new(Default::default()),
            ids: AtomicU64::new(0),
        });
        let notice_state = state.clone();
        state.jobs.set_notifier(Arc::new(move |job| {
            chat::job_settled_headless(&notice_state, job);
        }));
        let view = headless::create_session(&state, &workspace)?;
        Ok(Self {
            state,
            session_id: view.id,
            workspace,
        })
    }

    fn model(&self) -> String {
        self.state
            .config
            .lock()
            .map(|config| config.model.clone())
            .unwrap_or_default()
    }
}

/// An approval waiting for a key press.
pub(super) struct ApprovalPrompt {
    pub(super) request_id: String,
    pub(super) tool: String,
    pub(super) prompt: String,
    pub(super) detail: String,
}

pub(super) enum Overlay {
    Help,
    Sessions {
        sessions: Vec<SessionSummary>,
        selected: usize,
    },
}

pub(super) struct Notice {
    text: String,
    error: bool,
    at: Instant,
}

pub(super) struct Tui {
    pub(super) backend: Backend,
    pub(super) view: SessionView,
    pub(super) input: String,
    pub(super) cursor: usize,
    pub(super) history: Vec<String>,
    pub(super) history_index: Option<usize>,
    pub(super) scroll_from_bottom: u16,
    pub(super) running: bool,
    needs_reload: bool,
    pub(super) spinner: usize,
    /// Throughput on screen, held between updates and kept after the stream
    /// settles.
    pub(super) last_rate: Option<f64>,
    /// Newest throughput from the store, published once it settles.
    pending_rate: Option<f64>,
    rate_shown_at: Instant,
    pub(super) notice: Option<Notice>,
    pub(super) approval: Option<ApprovalPrompt>,
    pub(super) overlay: Option<Overlay>,
    /// Whether the terminal reports mouse events for the wheel instead of
    /// keeping the mouse for its own selection.
    mouse: bool,
    pub(super) quit: bool,
}

impl Tui {
    fn new(backend: Backend) -> Self {
        let view = headless::view(&backend.state, &backend.session_id)
            .unwrap_or_else(|_| empty_view(&backend));
        let running = view.running;
        let last_rate = view.tokens_per_second;
        Self {
            backend,
            view,
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            history_index: None,
            scroll_from_bottom: 0,
            running,
            needs_reload: false,
            spinner: 0,
            last_rate,
            pending_rate: None,
            rate_shown_at: Instant::now(),
            notice: None,
            approval: None,
            overlay: None,
            mouse: default_mouse(),
            quit: false,
        }
    }

    fn event_loop(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    ) -> Result<(), String> {
        let mut last_poll = Instant::now();
        let mut last_spinner = Instant::now();
        terminal
            .draw(|frame| render::draw(frame, self))
            .map_err(|error| error.to_string())?;
        while !self.quit {
            if event::poll(POLL).map_err(|error| error.to_string())? {
                match event::read().map_err(|error| error.to_string())? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
                    Event::Mouse(mouse) if self.mouse => self.mouse_wheel(mouse.kind),
                    Event::Resize(_, _) => {}
                    _ => {}
                }
            }
            if last_spinner.elapsed() >= Duration::from_millis(120) {
                self.spinner = self.spinner.wrapping_add(1);
                last_spinner = Instant::now();
            }
            if last_poll.elapsed() >= POLL {
                self.refresh();
                last_poll = Instant::now();
            }
            terminal
                .draw(|frame| render::draw(frame, self))
                .map_err(|error| error.to_string())?;
        }
        self.shutdown();
        Ok(())
    }

    fn refresh(&mut self) {
        if (self.running || self.needs_reload)
            && let Ok(view) = headless::view(&self.backend.state, &self.backend.session_id)
        {
            self.running = view.running;
            if let Some(rate) = view.tokens_per_second {
                self.pending_rate = Some(rate);
            }
            self.view = view;
            if !self.running {
                self.needs_reload = false;
            }
        }
        self.settle_rate();
        let pending = approval::pending_for(&self.backend.state, headless::WINDOW);
        match pending {
            Some((request_id, _run_id)) => {
                // Rebuild while it waits: the tool row carrying the prompt can
                // arrive after the approval itself.
                let item = self
                    .view
                    .items
                    .iter()
                    .find(|item| {
                        item.get("requestId").and_then(|value| value.as_str())
                            == Some(request_id.as_str())
                    })
                    .cloned()
                    .unwrap_or_default();
                self.approval = Some(ApprovalPrompt {
                    request_id,
                    tool: item
                        .get("name")
                        .and_then(|value| value.as_str())
                        .unwrap_or("tool")
                        .to_string(),
                    prompt: item
                        .get("approvalPrompt")
                        .and_then(|value| value.as_str())
                        .unwrap_or("Allow this tool call?")
                        .to_string(),
                    detail: item
                        .get("approvalDetail")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
            None => self.approval = None,
        }
    }

    /// Publish throughput on a readable cadence: the estimate moves with every
    /// chunk, so following it at each redraw makes the digits look animated.
    /// The first sample and the value after a reply stops show at once.
    fn settle_rate(&mut self) {
        let Some(rate) = self.pending_rate else {
            return;
        };
        if self.last_rate.is_none() || !self.running || self.rate_shown_at.elapsed() >= RATE_SETTLE
        {
            self.last_rate = Some(rate);
            self.pending_rate = None;
            self.rate_shown_at = Instant::now();
        }
    }

    fn clear_rate(&mut self) {
        self.last_rate = None;
        self.pending_rate = None;
        self.rate_shown_at = Instant::now();
    }

    fn key(&mut self, key: KeyEvent) {
        if self.overlay.is_some() {
            self.overlay_key(key);
            return;
        }
        if self.approval.is_some() {
            self.approval_key(key);
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let command = key.modifiers.contains(KeyModifiers::SUPER);
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            if self.running {
                self.stop();
            } else {
                self.quit = true;
            }
            return;
        }
        if ctrl && matches!(key.code, KeyCode::Char('d' | 'D')) {
            self.quit = true;
            return;
        }
        let modified = key
            .modifiers
            .intersects(KeyModifiers::SUPER | KeyModifiers::SHIFT | KeyModifiers::ALT);
        match key.code {
            KeyCode::Enter if modified => self.newline(),
            KeyCode::Enter => self.submit(),
            // Ctrl+J is the line break every terminal can send.
            KeyCode::Char('j' | 'J') if ctrl => self.newline(),
            KeyCode::Esc => {
                if self.running {
                    self.stop();
                }
            }
            KeyCode::PageUp => self.scroll_up(10),
            KeyCode::PageDown => self.scroll_down(10),
            KeyCode::Up => {
                if !self.move_line(true) {
                    self.history_previous();
                }
            }
            KeyCode::Down => {
                if !self.move_line(false) {
                    self.history_next();
                }
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.input.chars().count()),
            KeyCode::Home => self.cursor = self.line_bounds().0,
            KeyCode::End => self.cursor = self.line_bounds().1,
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Char(ch) if !ctrl && !command => self.insert(ch),
            _ => {}
        }
    }

    fn overlay_key(&mut self, key: KeyEvent) {
        let Some(overlay) = &mut self.overlay else {
            return;
        };
        match overlay {
            Overlay::Help => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                    self.overlay = None;
                }
            }
            Overlay::Sessions { sessions, selected } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => *selected = (*selected + 1).min(sessions.len().saturating_sub(1)),
                KeyCode::Enter => {
                    let id = sessions.get(*selected).map(|session| session.id.clone());
                    self.overlay = None;
                    if let Some(id) = id {
                        self.resume(&id);
                    }
                }
                KeyCode::Esc | KeyCode::Char('q') => self.overlay = None,
                _ => {}
            },
        }
    }

    fn approval_key(&mut self, key: KeyEvent) {
        let Some(prompt) = &self.approval else {
            return;
        };
        let (allow, always) = match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => (true, false),
            KeyCode::Char('a' | 'A') => (true, true),
            KeyCode::Char('n' | 'N') | KeyCode::Esc => (false, false),
            _ => return,
        };
        let request_id = prompt.request_id.clone();
        if let Err(error) =
            approval::resolve_headless(&self.backend.state, &request_id, allow, always)
        {
            self.message(error, true);
        }
        self.approval = None;
    }

    fn submit(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.input.clear();
        self.cursor = 0;
        self.history_index = None;
        if text.starts_with('/') && self.command(&text) {
            return;
        }
        self.history.push(text.clone());
        match headless::send(&self.backend.state, &self.backend.session_id, &text) {
            Ok(view) => {
                self.view = view;
                self.running = true;
                self.clear_rate();
                self.scroll_from_bottom = 0;
            }
            Err(error) => self.message(error, true),
        }
    }

    /// Handle an app command. Returns false when the text belongs to the agent.
    fn command(&mut self, text: &str) -> bool {
        let mut parts = text.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("");
        let argument = parts.next().unwrap_or("").trim();
        match name {
            "/quit" | "/exit" => self.quit = true,
            "/help" | "/?" => self.overlay = Some(Overlay::Help),
            "/new" => {
                if self.running {
                    self.message("Stop the current reply before starting a new chat.", true);
                } else {
                    match headless::create_session(&self.backend.state, &self.backend.workspace) {
                        Ok(view) => {
                            self.backend.session_id = view.id.clone();
                            self.view = view;
                            self.clear_rate();
                            self.scroll_from_bottom = 0;
                            self.needs_reload = false;
                            self.message("New chat.", false);
                        }
                        Err(error) => self.message(error, true),
                    }
                }
            }
            "/sessions" => self.open_sessions(),
            "/resume" => {
                if argument.is_empty() {
                    self.open_sessions();
                } else {
                    self.resume(argument);
                }
            }
            "/stop" => self.stop(),
            "/mouse" => {
                self.mouse = !self.mouse;
                self.sync_mouse();
                if self.mouse {
                    self.message("Mouse on: the wheel scrolls, Shift+drag selects.", false);
                } else {
                    self.message("Mouse off: drag to select, PgUp/PgDn scroll.", false);
                }
            }
            _ => return false,
        }
        true
    }

    fn open_sessions(&mut self) {
        match headless::sessions(&self.backend.state, &self.backend.workspace) {
            Ok(sessions) if sessions.is_empty() => self.message("No stored chats yet.", false),
            Ok(mut sessions) => {
                sessions.truncate(12);
                self.overlay = Some(Overlay::Sessions {
                    sessions,
                    selected: 0,
                })
            }
            Err(error) => self.message(error, true),
        }
    }

    fn resume(&mut self, id: &str) {
        if self.running {
            self.message("Stop the current reply before resuming another chat.", true);
            return;
        }
        let meta = match self.backend.state.chat.store().session_meta(id) {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                self.message("That chat no longer exists.", true);
                return;
            }
            Err(error) => {
                self.message(error, true);
                return;
            }
        };
        if Path::new(&meta.workspace) != self.backend.workspace {
            self.message("That chat belongs to another workspace.", true);
            return;
        }
        match headless::view(&self.backend.state, id) {
            Ok(view) => {
                self.backend.session_id = id.to_string();
                self.running = view.running;
                self.clear_rate();
                self.last_rate = view.tokens_per_second;
                self.view = view;
                self.scroll_from_bottom = 0;
                self.needs_reload = false;
                self.message(format!("Resumed {id}."), false);
            }
            Err(error) => self.message(error, true),
        }
    }

    fn stop(&mut self) {
        if headless::stop(&self.backend.state, &self.backend.session_id) {
            self.message("Stopping…", false);
            self.running = false;
            self.needs_reload = true;
        }
    }

    fn shutdown(&mut self) {
        if let Some((request_id, _)) = approval::pending_for(&self.backend.state, headless::WINDOW)
            && let Err(error) =
                approval::resolve_headless(&self.backend.state, &request_id, false, false)
        {
            self.message(error, true);
        }
        if headless::running(&self.backend.state, &self.backend.session_id) {
            headless::stop(&self.backend.state, &self.backend.session_id);
            let deadline = Instant::now() + Duration::from_secs(3);
            while headless::running(&self.backend.state, &self.backend.session_id)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// A wheel notch scrolls the transcript instead of the terminal buffer.
    fn mouse_wheel(&mut self, kind: MouseEventKind) {
        match kind {
            MouseEventKind::ScrollUp => self.scroll_up(3),
            MouseEventKind::ScrollDown => self.scroll_down(3),
            _ => {}
        }
    }

    /// Tell the terminal whether the wheel or its own selection owns the mouse.
    fn sync_mouse(&self) {
        if !io::stdout().is_terminal() {
            return;
        }
        let sent = if self.mouse {
            execute!(io::stdout(), EnableMouseCapture)
        } else {
            execute!(io::stdout(), DisableMouseCapture)
        };
        let _ = sent;
    }

    fn scroll_up(&mut self, lines: u16) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(lines);
    }

    fn scroll_down(&mut self, lines: u16) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    fn history_previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let index = self
            .history_index
            .map_or(self.history.len() - 1, |index| index.saturating_sub(1));
        self.history_index = Some(index);
        self.input = self.history[index].clone();
        self.cursor = self.input.chars().count();
    }

    fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 >= self.history.len() {
            self.history_index = None;
            self.input.clear();
            self.cursor = 0;
        } else {
            self.history_index = Some(index + 1);
            self.input = self.history[index + 1].clone();
            self.cursor = self.input.chars().count();
        }
    }

    fn insert(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let byte = self.byte_index(self.cursor);
        self.input.insert(byte, ch);
        self.cursor += 1;
    }

    /// Break the draft at the cursor instead of sending it.
    fn newline(&mut self) {
        let byte = self.byte_index(self.cursor);
        self.input.insert(byte, '\n');
        self.cursor += 1;
    }

    /// Char indices of the draft line that holds the cursor.
    fn line_bounds(&self) -> (usize, usize) {
        let chars: Vec<char> = self.input.chars().collect();
        let cursor = self.cursor.min(chars.len());
        let start = chars[..cursor]
            .iter()
            .rposition(|ch| *ch == '\n')
            .map_or(0, |index| index + 1);
        let end = chars[cursor..]
            .iter()
            .position(|ch| *ch == '\n')
            .map_or(chars.len(), |index| cursor + index);
        (start, end)
    }

    /// Move one draft line up or down, keeping the column. False when there is
    /// no line that way, so history keeps the key.
    fn move_line(&mut self, up: bool) -> bool {
        let chars: Vec<char> = self.input.chars().collect();
        let cursor = self.cursor.min(chars.len());
        let (start, end) = self.line_bounds();
        let column = cursor - start;
        if up {
            if start == 0 {
                return false;
            }
            let newline = start - 1;
            let previous = chars[..newline]
                .iter()
                .rposition(|ch| *ch == '\n')
                .map_or(0, |index| index + 1);
            self.cursor = previous + column.min(newline - previous);
        } else {
            if end >= chars.len() {
                return false;
            }
            let next = end + 1;
            let limit = chars[next..]
                .iter()
                .position(|ch| *ch == '\n')
                .map_or(chars.len(), |index| next + index);
            self.cursor = next + column.min(limit - next);
        }
        true
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor -= 1;
        let byte = self.byte_index(self.cursor);
        self.input.remove(byte);
    }

    fn delete(&mut self) {
        if self.cursor >= self.input.chars().count() {
            return;
        }
        let byte = self.byte_index(self.cursor);
        self.input.remove(byte);
    }

    fn byte_index(&self, char_index: usize) -> usize {
        self.input
            .char_indices()
            .nth(char_index)
            .map(|(index, _)| index)
            .unwrap_or(self.input.len())
    }

    fn message(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    /// The transient footer message, if it has not expired.
    pub(super) fn notice_text(&self) -> Option<(&str, bool)> {
        let notice = self.notice.as_ref()?;
        (notice.at.elapsed() < NOTICE_TTL).then_some((notice.text.as_str(), notice.error))
    }
}

fn empty_view(backend: &Backend) -> SessionView {
    SessionView {
        id: backend.session_id.clone(),
        workspace: backend.workspace.to_string_lossy().into_owned(),
        title: String::new(),
        updated_at: 0,
        turns: 0,
        items: Vec::new(),
        pending: Vec::new(),
        pending_revision: 0,
        first_seq: None,
        has_more: false,
        context: None,
        last_usage: None,
        tokens_per_second: None,
        running: false,
        blocked: false,
        compacting: false,
        active_run_id: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppConfig;
    use ratatui::backend::TestBackend;

    fn app() -> (Tui, PathBuf) {
        let (state, store, root) = crate::chat::test_support::state(AppConfig::default());
        store
            .create_session("s", &root.to_string_lossy(), 1)
            .unwrap();
        let backend = Backend {
            state,
            session_id: "s".into(),
            workspace: root.clone(),
        };
        (Tui::new(backend), root)
    }

    #[test]
    fn edits_multibyte_input_by_character() {
        let (mut tui, root) = app();
        tui.insert('你');
        tui.insert('a');
        tui.insert('b');
        assert_eq!(tui.input, "你ab");
        tui.cursor = 1;
        tui.backspace();
        assert_eq!(tui.input, "ab");
        tui.cursor = 1;
        tui.delete();
        assert_eq!(tui.input, "a");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn recalls_prompt_history() {
        let (mut tui, root) = app();
        tui.history = vec!["first".into(), "second".into()];
        tui.history_previous();
        assert_eq!(tui.input, "second");
        tui.history_previous();
        assert_eq!(tui.input, "first");
        tui.history_next();
        assert_eq!(tui.input, "second");
        tui.history_next();
        assert!(tui.input.is_empty());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_wheel_scrolls_the_transcript() {
        let (mut tui, root) = app();
        tui.mouse_wheel(MouseEventKind::ScrollUp);
        assert_eq!(tui.scroll_from_bottom, 3);
        tui.mouse_wheel(MouseEventKind::ScrollDown);
        assert_eq!(tui.scroll_from_bottom, 0);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn app_commands_do_not_reach_the_agent() {
        let (mut tui, root) = app();
        assert!(tui.command("/help"));
        assert!(matches!(tui.overlay, Some(Overlay::Help)));
        tui.overlay = None;
        assert!(tui.command("/quit"));
        assert!(tui.quit);
        assert!(!tui.command("/unknown stays with the agent"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn modified_enter_breaks_the_line() {
        let (mut tui, root) = app();
        tui.insert('a');
        tui.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SUPER));
        tui.insert('b');
        assert_eq!(tui.input, "a\nb");
        assert!(tui.history.is_empty(), "a line break must not send");
        tui.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        assert_eq!(tui.input, "a\nb\n");
        assert!(tui.history.is_empty(), "Ctrl+J must not send either");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn arrow_keys_stay_inside_a_multiline_draft() {
        let (mut tui, root) = app();
        tui.history = vec!["earlier".into()];
        tui.input = "one\ntwo".into();
        tui.cursor = 7;
        tui.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(tui.cursor, 3, "the column carries to the line above");
        assert_eq!(tui.input, "one\ntwo", "history waits for the first line");
        tui.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(tui.input, "earlier");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn holds_the_published_throughput_between_samples() {
        let (mut tui, root) = app();
        tui.running = true;
        tui.pending_rate = Some(40.0);
        tui.settle_rate();
        assert_eq!(tui.last_rate, Some(40.0));
        tui.pending_rate = Some(41.0);
        tui.settle_rate();
        assert_eq!(tui.last_rate, Some(40.0), "a sample waits out the window");
        tui.running = false;
        tui.settle_rate();
        assert_eq!(
            tui.last_rate,
            Some(41.0),
            "a finished reply shows its final rate"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn draws_every_line_of_a_multiline_draft() {
        let (mut tui, root) = app();
        tui.input = "first line\nsecond line".into();
        tui.cursor = tui.input.chars().count();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut tui))
            .unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("first line"), "{screen}");
        assert!(screen.contains("second line"), "{screen}");
        assert!(screen.contains("Oaklet"), "{screen}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn the_mouse_command_toggles_wheel_scrolling() {
        let (mut tui, root) = app();
        let before = tui.mouse;
        assert!(tui.command("/mouse"));
        assert_eq!(tui.mouse, !before);
        assert!(tui.command("/mouse"));
        assert_eq!(tui.mouse, before);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn backend_opens_a_session_from_the_saved_config() {
        let root = crate::tools::test_support::temp_root("tui-backend");
        let config = root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.json"), r#"{"apiKey":"test"}"#).unwrap();
        let backend = Backend::open_at(root.clone(), &config, &root.join("data")).unwrap();
        assert_eq!(backend.workspace, root);
        assert!(headless::view(&backend.state, &backend.session_id).is_ok());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn backend_refuses_a_missing_api_key() {
        let root = crate::tools::test_support::temp_root("tui-no-key");
        let config = root.join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.json"), "{}").unwrap();
        let error = match Backend::open_at(root.clone(), &config, &root.join("data")) {
            Ok(_) => panic!("a missing key must fail"),
            Err(error) => error,
        };
        assert!(error.contains("API key"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn submits_a_turn_and_streams_the_reply() {
        use std::time::{Duration, Instant};

        let (base_url, server) = crate::chat::test_support::sse_server(&[
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\" from the tui\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        let root = crate::tools::test_support::temp_root("tui-turn");
        let config_dir = root.join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("config.json"),
            format!(r#"{{"apiKey":"test","baseUrl":"{base_url}"}}"#),
        )
        .unwrap();
        let backend = Backend::open_at(root.clone(), &config_dir, &root.join("data")).unwrap();
        let mut tui = Tui::new(backend);
        tui.input = "hi".into();
        tui.cursor = 2;
        tui.submit();
        let deadline = Instant::now() + Duration::from_secs(10);
        while tui.running {
            tui.refresh();
            assert!(Instant::now() < deadline, "the tui turn did not finish");
            std::thread::sleep(Duration::from_millis(20));
        }
        tui.refresh();
        let text: String = tui
            .view
            .items
            .iter()
            .filter(|item| item.get("kind").and_then(|kind| kind.as_str()) == Some("assistant"))
            .filter_map(|item| item.get("text").and_then(|text| text.as_str()))
            .collect();
        assert_eq!(text, "hello from the tui");
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut tui))
            .unwrap();
        assert!(
            terminal
                .backend()
                .to_string()
                .contains("hello from the tui")
        );
        server.join().unwrap();
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn draws_every_transcript_item() {
        use serde_json::json;
        let (mut tui, root) = app();
        tui.view.items = vec![
            json!({"kind":"user","text":"fix it"}),
            json!({"kind":"reasoning","text":"looking"}),
            json!({"kind":"assistant","text":"done","streaming":true}),
            json!({"kind":"tool","name":"run_command","status":"error","summary":"cargo test","output":"\u{1b}[31mfailed\u{1b}[0m","diffs":[{"path":"src/a.rs","added":2,"removed":1}]}),
            json!({"kind":"notice","tone":"muted","text":"note"}),
            json!({"kind":"plan","version":1,"status":"draft","steps":"1. step"}),
        ];
        tui.view.pending = vec![crate::chat::PendingInputView {
            id: "p".into(),
            mode: crate::chat::InputMode::Steer,
            text: "also this".into(),
            attachments: None,
        }];
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut tui))
            .unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("fix it"));
        assert!(screen.contains("cargo test"));
        assert!(screen.contains("steering"));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn draws_token_throughput_in_the_usage_line() {
        let (mut tui, root) = app();
        tui.last_rate = Some(42.34);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut tui))
            .unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("42.3 tok/s"), "{screen}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn draws_a_welcome_transcript() {
        let (mut tui, root) = app();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut tui))
            .unwrap();
        let screen = terminal.backend().to_string();
        assert!(screen.contains("Oaklet"));
        assert!(screen.contains("/help"));
        std::fs::remove_dir_all(root).ok();
    }
}
