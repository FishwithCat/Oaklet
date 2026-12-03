//! One language-server process and the protocol calls the code tools need.
//!
//! The session keeps saved documents open as LSP overlays, answers the requests
//! a server makes of its client, and converts protocol positions to the
//! 1-based Unicode positions the model sees.

use std::{
    collections::BTreeMap,
    ops::ControlFlow,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_lsp::{MainLoop, ResponseError, ServerSocket, router::Router};
use lsp_types::{
    CodeAction, CodeActionTriggerKind, Position, Range, Url, WorkspaceEdit, notification, request,
};
use serde_json::{Value, json};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::Notify,
    task::JoinHandle,
};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use super::{Language, LspError, Result, documents, framing, server::ServerCommand};
use crate::shell_env::ApplyEnvironment;
use crate::tools::Cancel;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Location {
    pub path: PathBuf,
    pub line: u32,
    pub column: u32,
    /// Outside the workspace: the server's UTF-16 columns are reported as-is.
    pub external: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Symbol {
    pub name: String,
    pub kind: u32,
    pub location: Location,
    pub children: Vec<Symbol>,
}

#[derive(Clone, Debug)]
pub(crate) enum Data {
    Symbols(Vec<Symbol>),
    Locations(Vec<Location>),
}

#[derive(Clone, Debug)]
pub(crate) struct QueryResult {
    pub data: Data,
    /// True when the server reported more entries than the caller asked for.
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum Query {
    Symbols,
    Definition { line: u32, column: u32 },
    References { line: u32, column: u32 },
}

pub(crate) enum RenameTarget<'a> {
    Position {
        line: u32,
        column: u32,
        symbol: Option<&'a str>,
    },
    Symbol(&'a str),
}

#[derive(Clone, Debug)]
pub(crate) struct Action {
    pub title: String,
    pub kind: Option<String>,
    pub preferred: bool,
}

#[derive(Default)]
struct ClientState {
    progress: Mutex<BTreeMap<String, String>>,
    progress_changed: Notify,
    /// Edits the server asked to apply while a command was running.
    pending_edits: Mutex<Vec<WorkspaceEdit>>,
}

pub(crate) struct Session {
    socket: ServerSocket,
    child: Child,
    #[cfg(unix)]
    group: GroupGuard,
    tasks: Vec<JoinHandle<()>>,
    alive: Arc<AtomicBool>,
    pid: u32,
    stderr: Arc<Mutex<Vec<u8>>>,
    capabilities: Value,
    workspace: PathBuf,
    language: Language,
    documents: BTreeMap<PathBuf, (i32, String)>,
    client: Arc<ClientState>,
}

impl Session {
    pub(crate) async fn start(
        workspace: &Path,
        root: &Path,
        language: Language,
        command: &ServerCommand,
        cancel: &Cancel,
    ) -> Result<Self> {
        let settings = json!({});
        let client = Arc::new(ClientState::default());
        let progress = client.clone();
        let edits = client.clone();
        let (mainloop, socket) = MainLoop::new_client(move |_| {
            let mut router = Router::<_, ResponseError>::new(settings.clone());
            router.request::<request::WorkspaceConfiguration, _>(|config, params| {
                let config = config.clone();
                let values = params
                    .items
                    .iter()
                    .map(|item| {
                        let section = item.section.as_deref().unwrap_or("");
                        if section.is_empty() {
                            return config.clone();
                        }
                        section
                            .split('.')
                            .fold(&config, |value, key| &value[key])
                            .clone()
                    })
                    .collect();
                async move { Ok(values) }
            });
            router.request::<request::WorkDoneProgressCreate, _>(|_, _| async { Ok(()) });
            router.request::<request::ApplyWorkspaceEdit, _>(move |_, params| {
                let edits = edits.clone();
                async move {
                    // Applied by the tool that triggered the command, after the
                    // response, through the same validated edit applier.
                    edits.pending_edits.lock().unwrap().push(params.edit);
                    Ok(lsp_types::ApplyWorkspaceEditResponse {
                        applied: true,
                        failure_reason: None,
                        failed_change: None,
                    })
                }
            });
            router.request::<request::RegisterCapability, _>(|_, _| async { Ok(()) });
            router.request::<request::UnregisterCapability, _>(|_, _| async { Ok(()) });
            router.unhandled_notification(move |_, notification| {
                if notification.method == "$/progress" {
                    let token = notification.params["token"].to_string();
                    let value = &notification.params["value"];
                    {
                        let mut active = progress.progress.lock().unwrap();
                        if value["kind"] == "end" {
                            active.remove(&token);
                        } else if token.len() <= 128
                            && (active.len() < 64 || active.contains_key(&token))
                        {
                            let message = value["message"]
                                .as_str()
                                .or_else(|| value["title"].as_str())
                                .unwrap_or("Analyzing");
                            active.insert(token, message.chars().take(1024).collect());
                        }
                    }
                    progress.progress_changed.notify_waiters();
                }
                ControlFlow::Continue(())
            });
            router
        });

        let mut process = Command::new(&command.program);
        process.apply_environment();
        process
            .args(&command.args)
            .current_dir(root)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        process.process_group(0);
        let mut child = process.spawn().map_err(|error| {
            LspError::Unavailable(format!(
                "Cannot start {} for {}: {error}",
                command.program.display(),
                language.name()
            ))
        })?;
        #[cfg(unix)]
        let group = GroupGuard {
            pid: child.id().unwrap_or_default(),
            armed: true,
        };
        let pid = child.id().unwrap_or_default();
        super::register_server(pid);
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Backend("Language server has no stdout".into()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Backend("Language server has no stdin".into()))?;
        let mut errors = child
            .stderr
            .take()
            .ok_or_else(|| LspError::Backend("Language server has no stderr".into()))?;

        let (reader, writer) = tokio::io::duplex(64 * 1024);
        let alive = Arc::new(AtomicBool::new(true));
        let running = alive.clone();
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let tail = stderr.clone();
        let loop_socket = socket.clone();
        let tasks = vec![
            tokio::spawn(async move {
                let _ = framing::forward_bounded(stdout, writer).await;
            }),
            tokio::spawn(async move {
                // Keep the socket alive until the aborted protocol task exits.
                let _socket = loop_socket;
                let _ = mainloop
                    .run_buffered(reader.compat(), stdin.compat_write())
                    .await;
                running.store(false, Ordering::Release);
            }),
            tokio::spawn(async move {
                let mut buffer = [0; 4096];
                while let Ok(count) = errors.read(&mut buffer).await {
                    if count == 0 {
                        break;
                    }
                    let mut tail = tail.lock().unwrap();
                    tail.extend_from_slice(&buffer[..count]);
                    if tail.len() > 8192 {
                        let excess = tail.len() - 8192;
                        tail.drain(..excess);
                    }
                }
            }),
        ];

        let mut session = Self {
            socket,
            child,
            #[cfg(unix)]
            group,
            tasks,
            alive,
            pid,
            stderr,
            capabilities: Value::Null,
            workspace: workspace.to_path_buf(),
            language,
            documents: BTreeMap::new(),
            client,
        };
        let uri = Url::from_directory_path(root)
            .map_err(|_| LspError::Invalid("Invalid project URI".into()))?;
        let initialization_options = if language == Language::TypeScript {
            // The syntax server can return incomplete cross-file results while the project loads.
            json!({"tsserver": {"useSyntaxServer": "never"}})
        } else {
            json!({})
        };
        let initialized = session
            .request::<request::Initialize>(
                json!({
                    "processId": std::process::id(),
                    "rootUri": uri,
                    "workspaceFolders": [{
                        "uri": uri,
                        "name": root.file_name().unwrap_or_default().to_string_lossy(),
                    }],
                    "capabilities": {
                        "general": {"positionEncodings": ["utf-16", "utf-8", "utf-32"]},
                        "textDocument": {
                            "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                            "definition": {"linkSupport": true},
                            "rename": {"prepareSupport": false},
                            "codeAction": {
                                "codeActionLiteralSupport": {
                                    "codeActionKind": {
                                        "valueSet": ["quickfix", "refactor", "refactor.extract",
                                            "refactor.inline", "refactor.rewrite", "source"]
                                    }
                                },
                                "resolveSupport": {"properties": ["edit"]},
                                "dataSupport": true
                            }
                        },
                        "workspace": {
                            "workspaceEdit": {"documentChanges": true},
                            "configuration": true
                        },
                        "window": {"workDoneProgress": true}
                    },
                    "initializationOptions": initialization_options,
                    "clientInfo": {"name": "oaklet", "version": env!("CARGO_PKG_VERSION")}
                }),
                Duration::from_secs(60),
                cancel,
            )
            .await;
        let result = match initialized {
            Ok(result) => result,
            Err(error) => {
                session.finish().await;
                return Err(error);
            }
        };
        session.capabilities = result["capabilities"].clone();
        if session
            .capabilities
            .get("positionEncoding")
            .and_then(Value::as_str)
            .is_some_and(|encoding| !["utf-16", "utf-8", "utf-32"].contains(&encoding))
        {
            session.finish().await;
            return Err(LspError::Unsupported(
                "Server selected an unsupported position encoding".into(),
            ));
        }
        session
            .socket
            .notify::<notification::Initialized>(lsp_types::InitializedParams {})
            .map_err(|error| LspError::Backend(error.to_string()))?;
        let _ = session
            .socket
            .notify::<notification::DidChangeConfiguration>(
                lsp_types::DidChangeConfigurationParams {
                    settings: json!({"rust-analyzer": {}}),
                },
            );
        if let Err(error) = session.wait_ready(cancel).await {
            session.finish().await;
            return Err(error);
        }
        Ok(session)
    }

    pub(crate) fn alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn encoding(&self) -> &str {
        self.capabilities["positionEncoding"]
            .as_str()
            .unwrap_or("utf-16")
    }

    fn supports(&self, capability: &str) -> bool {
        self.capabilities
            .get(capability)
            .is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
    }

    /// The session's overlay state, so the edit applier can verify that the
    /// server computed its ranges against the versions Oaklet still has.
    pub(crate) fn open_documents(&self) -> &BTreeMap<PathBuf, (i32, String)> {
        &self.documents
    }

    fn failure(&self) -> LspError {
        let stderr = self.stderr.lock().unwrap();
        let stderr = String::from_utf8_lossy(&stderr);
        let stderr = stderr.trim();
        if stderr.is_empty() {
            LspError::Backend("Language server stopped.".into())
        } else {
            LspError::Backend(format!("Language server stopped: {stderr}"))
        }
    }

    /// Wait for a server-reported indexing pass, but do not stall servers that
    /// never report one. A late progress token gets a short grace period.
    async fn wait_ready(&self, cancel: &Cancel) -> Result<()> {
        let started = tokio::time::Instant::now();
        let deadline = started + Duration::from_secs(90);
        let grace = Duration::from_millis(1200);
        loop {
            let indexing = {
                let active = self.client.progress.lock().unwrap();
                active.values().any(|message| {
                    let message = message.to_ascii_lowercase();
                    message.contains("index") || message.contains("loading")
                })
            };
            if !indexing && started.elapsed() >= grace {
                return Ok(());
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(LspError::Cancelled),
                _ = self.client.progress_changed.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                _ = tokio::time::sleep_until(deadline) => {
                    return Err(LspError::Timeout);
                }
            }
        }
    }

    async fn request<R>(&self, params: Value, deadline: Duration, cancel: &Cancel) -> Result<Value>
    where
        R: request::Request + 'static,
        R::Params: Send + serde::de::DeserializeOwned + 'static,
        R::Result: Send + serde::Serialize + 'static,
    {
        if !self.alive() {
            return Err(self.failure());
        }
        let params =
            serde_json::from_value(params).map_err(|error| LspError::Backend(error.to_string()))?;
        // The task runs to completion even when the caller times out, so a late
        // response is consumed instead of leaving the socket waiting forever.
        let socket = self.socket.clone();
        let task = tokio::spawn(async move { socket.request::<R>(params).await });
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(LspError::Cancelled),
            result = tokio::time::timeout(deadline, task) => {
                match result {
                    Err(_) => Err(LspError::Timeout),
                    Ok(Err(error)) => Err(LspError::Backend(format!("Language server task failed: {error}"))),
                    Ok(Ok(Err(async_lsp::Error::Response(error))))
                        if error.code == async_lsp::ErrorCode::METHOD_NOT_FOUND =>
                    {
                        Err(LspError::Unsupported(format!("{} is not supported.", R::METHOD)))
                    }
                    Ok(Ok(Err(async_lsp::Error::Response(error))))
                        if error.code == async_lsp::ErrorCode::SERVER_NOT_INITIALIZED
                            || error.code == async_lsp::ErrorCode::CONTENT_MODIFIED =>
                    {
                        Err(LspError::NotReady(error.message))
                    }
                    Ok(Ok(Err(error))) => Err(LspError::Backend(error.to_string())),
                    Ok(Ok(Ok(result))) => {
                        serde_json::to_value(result).map_err(|error| LspError::Backend(error.to_string()))
                    }
                }
            }
        }
    }

    async fn request_semantic<R>(&self, params: Value, cancel: &Cancel) -> Result<Value>
    where
        R: request::Request + 'static,
        R::Params: Send + serde::de::DeserializeOwned + 'static,
        R::Result: Send + serde::Serialize + 'static,
    {
        for _ in 0..6 {
            let result = self
                .request::<R>(params.clone(), Duration::from_secs(30), cancel)
                .await;
            // rust-analyzer can also report "No references found" during a cold rename.
            let retry = matches!(&result, Err(LspError::NotReady(_)))
                || (R::METHOD == <request::Rename as request::Request>::METHOD
                    && matches!(&result, Err(LspError::Backend(message))
                        if message.contains("No references found")));
            if !retry {
                return result;
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(LspError::Cancelled),
                _ = tokio::time::sleep(Duration::from_millis(300)) => {}
            }
        }
        self.request::<R>(params, Duration::from_secs(30), cancel)
            .await
    }

    fn position(&self, path: &Path, line: u32, column: u32) -> Result<Position> {
        let text = &self
            .documents
            .get(path)
            .ok_or_else(|| {
                LspError::NotReady("The file is not open in the language server.".into())
            })?
            .1;
        documents::from_model(text, line, column, self.encoding())
    }

    fn uri(path: &Path) -> Result<Url> {
        Url::from_file_path(path)
            .map_err(|_| LspError::Invalid(format!("Invalid file path: {}", path.display())))
    }

    pub(crate) async fn query(
        &mut self,
        path: &Path,
        query: &Query,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<QueryResult> {
        let capability = match query {
            Query::Symbols => "documentSymbolProvider",
            Query::Definition { .. } => "definitionProvider",
            Query::References { .. } => "referencesProvider",
        };
        if !self.supports(capability) {
            return Err(LspError::Unsupported(format!(
                "The {} server does not support this query.",
                self.language.name()
            )));
        }
        self.sync_document(path).await?;
        let uri = Self::uri(path)?;
        let params = match query {
            Query::Symbols => json!({"textDocument": {"uri": uri}}),
            Query::Definition { line, column } | Query::References { line, column } => {
                let position = self.position(path, *line, *column)?;
                json!({"textDocument": {"uri": uri}, "position": position})
            }
        };
        let data = match query {
            Query::Symbols => {
                let value = self
                    .request_semantic::<request::DocumentSymbolRequest>(params, cancel)
                    .await?;
                let mut symbols = Vec::new();
                for item in value.as_array().into_iter().flatten() {
                    if item.get("location").is_some() {
                        symbols.push(self.symbol_information(item)?);
                    } else {
                        symbols.push(self.document_symbol(item, &uri)?);
                    }
                }
                Data::Symbols(symbols)
            }
            Query::Definition { .. } => {
                let value = self
                    .request_semantic::<request::GotoDefinition>(params, cancel)
                    .await?;
                let items: Vec<Value> = if value.is_null() {
                    Vec::new()
                } else if let Some(items) = value.as_array() {
                    items.clone()
                } else {
                    vec![value]
                };
                let locations = items
                    .iter()
                    .map(|item| {
                        if item.get("targetUri").is_some() {
                            self.location(&item["targetUri"], &item["targetSelectionRange"])
                        } else {
                            self.location(&item["uri"], &item["range"])
                        }
                    })
                    .collect::<Result<Vec<_>>>()?;
                Data::Locations(locations)
            }
            Query::References { .. } => {
                let mut params = params;
                params["context"] = json!({"includeDeclaration": false});
                let value = self
                    .request_semantic::<request::References>(params, cancel)
                    .await?;
                let locations = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|item| self.location(&item["uri"], &item["range"]))
                    .collect::<Result<Vec<_>>>()?;
                Data::Locations(locations)
            }
        };
        let truncated = match &data {
            Data::Symbols(items) => items.len() > limit,
            Data::Locations(items) => items.len() > limit,
        };
        Ok(QueryResult { data, truncated })
    }

    pub(crate) async fn rename(
        &mut self,
        path: &Path,
        target: RenameTarget<'_>,
        new_name: &str,
        cancel: &Cancel,
    ) -> Result<WorkspaceEdit> {
        if !self.supports("renameProvider") {
            return Err(LspError::Unsupported(format!(
                "The {} server does not support rename.",
                self.language.name()
            )));
        }
        self.sync_open_documents().await?;
        let (line, column, symbol) = match target {
            RenameTarget::Position {
                line,
                column,
                symbol,
            } => {
                self.sync_document(path).await?;
                (line, column, symbol)
            }
            RenameTarget::Symbol(name) => {
                let (line, column) = self.rename_position(path, name, cancel).await?;
                (line, column, Some(name))
            }
        };
        let position = self.position(path, line, column)?;
        if let Some(name) = symbol {
            self.check_rename_symbol(path, position, name)?;
        }
        let params = json!({
            "textDocument": {"uri": Self::uri(path)?},
            "position": position,
            "newName": new_name,
        });
        let edit = self
            .request_semantic::<request::Rename>(params, cancel)
            .await?;
        let edit: Option<WorkspaceEdit> =
            serde_json::from_value(edit).map_err(|error| LspError::Backend(error.to_string()))?;
        edit.ok_or_else(|| {
            LspError::Invalid(
                "The language server cannot rename this symbol; check that the position is on a declaration."
                    .into(),
            )
        })
    }

    async fn rename_position(
        &mut self,
        path: &Path,
        name: &str,
        cancel: &Cancel,
    ) -> Result<(u32, u32)> {
        let result = self
            .query(path, &Query::Symbols, usize::MAX, cancel)
            .await?;
        let Data::Symbols(mut symbols) = result.data else {
            unreachable!("symbol query returned another result kind");
        };
        let mut position = None;
        while let Some(symbol) = symbols.pop() {
            let location = symbol.location;
            // SourceKit-LSP reports function names with their argument labels.
            let matches_name = symbol.name == name
                || (self.language == Language::Swift
                    && symbol
                        .name
                        .split_once('(')
                        .is_some_and(|(base, _)| base == name));
            if matches_name && !location.external && location.path == path {
                let next = (location.line, location.column);
                if position.is_some_and(|previous| previous != next) {
                    return Err(LspError::Invalid(format!(
                        "Multiple declarations named {name:?} in this file. Pass the intended line and column."
                    )));
                }
                position = Some(next);
            }
            symbols.extend(symbol.children);
        }
        position.ok_or_else(|| LspError::Invalid(format!(
            "No declaration named {name:?} in this file. Check the file and name, or pass line and column."
        )))
    }

    fn check_rename_symbol(&self, path: &Path, position: Position, name: &str) -> Result<()> {
        let name = match (self.language, name.split_once('(')) {
            (Language::Swift, Some((base, _))) => base,
            _ => name,
        };
        let text = &self.documents[path].1;
        let offset = documents::offset(text, position, self.encoding())?;
        let identifier_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        if text[..offset].ends_with(identifier_char)
            || text[offset..]
                .strip_prefix(name)
                .is_none_or(|tail| tail.starts_with(identifier_char))
        {
            return Err(LspError::Invalid(format!(
                "Expected the first character of {name:?} at the rename position. Use explore_context with the symbol name and declaration file path for its exact position."
            )));
        }
        Ok(())
    }

    pub(crate) async fn actions(
        &mut self,
        path: &Path,
        range: (u32, u32, u32, u32),
        only: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Vec<Action>> {
        Ok(self
            .code_actions(path, range, only, cancel)
            .await?
            .into_iter()
            .map(|action| Action {
                title: action.title,
                kind: action.kind.map(|kind| kind.as_str().to_owned()),
                preferred: action.is_preferred.unwrap_or(false),
            })
            .collect())
    }

    pub(crate) async fn apply_action(
        &mut self,
        path: &Path,
        range: (u32, u32, u32, u32),
        only: Option<&str>,
        title: &str,
        cancel: &Cancel,
    ) -> Result<Vec<WorkspaceEdit>> {
        let actions = self.code_actions(path, range, only, cancel).await?;
        let matches: Vec<_> = actions
            .into_iter()
            .filter(|action| action.title == title)
            .collect();
        let action = match matches.len() {
            0 => {
                return Err(LspError::Invalid(format!(
                    "No code action titled {title:?} is available at this position."
                )));
            }
            1 => matches.into_iter().next().unwrap(),
            _ => {
                return Err(LspError::Invalid(format!(
                    "More than one code action is titled {title:?}; pick a more specific one."
                )));
            }
        };
        let action = if action.edit.is_none() && action.command.is_none() {
            self.resolve(action, cancel).await?
        } else {
            action
        };
        let mut edits = Vec::new();
        if let Some(edit) = action.edit {
            edits.push(edit);
        }
        if let Some(command) = action.command {
            self.client.pending_edits.lock().unwrap().clear();
            self.request::<request::ExecuteCommand>(
                json!({
                    "command": command.command,
                    "arguments": command.arguments.unwrap_or_default(),
                }),
                Duration::from_secs(60),
                cancel,
            )
            .await?;
            edits.extend(self.client.pending_edits.lock().unwrap().drain(..));
        }
        if edits.is_empty() {
            return Err(LspError::Invalid(
                "The code action produced no edit. It may need a running language server or a newer index."
                    .into(),
            ));
        }
        Ok(edits)
    }

    async fn code_actions(
        &mut self,
        path: &Path,
        range: (u32, u32, u32, u32),
        only: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Vec<CodeAction>> {
        if !self.supports("codeActionProvider") {
            return Err(LspError::Unsupported(format!(
                "The {} server does not support code actions.",
                self.language.name()
            )));
        }
        self.sync_open_documents().await?;
        self.sync_document(path).await?;
        let start = self.position(path, range.0, range.1)?;
        let end = self.position(path, range.2, range.3)?;
        if end < start {
            return Err(LspError::Invalid(
                "The action range ends before it starts.".into(),
            ));
        }
        let mut context = json!({
            "diagnostics": [],
            "triggerKind": CodeActionTriggerKind::INVOKED,
        });
        if let Some(kind) = only {
            context["only"] = json!([kind]);
        }
        let params = json!({
            "textDocument": {"uri": Self::uri(path)?},
            "range": Range::new(start, end),
            "context": context,
        });
        let value = self
            .request_semantic::<request::CodeActionRequest>(params, cancel)
            .await?;
        let actions = value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| {
                let action: CodeAction = serde_json::from_value(value.clone()).ok()?;
                if action.disabled.is_some() {
                    return None;
                }
                if action.edit.is_none() && action.command.is_none() && action.data.is_none() {
                    return None;
                }
                Some(action)
            })
            .collect();
        Ok(actions)
    }

    async fn resolve(&self, action: CodeAction, cancel: &Cancel) -> Result<CodeAction> {
        let value = self
            .request::<request::CodeActionResolveRequest>(
                serde_json::to_value(action)
                    .map_err(|error| LspError::Backend(error.to_string()))?,
                Duration::from_secs(30),
                cancel,
            )
            .await?;
        serde_json::from_value(value).map_err(|error| LspError::Backend(error.to_string()))
    }

    /// Re-read a file after an edit so later queries see the new overlay.
    pub(crate) async fn sync_paths(&mut self, paths: &[PathBuf]) {
        for path in paths {
            let _ = self.sync_document(path).await;
        }
    }

    /// Re-read every open overlay before a request whose edits may target
    /// other files. Otherwise the server computes ranges from stale text that
    /// an ordinary editor or `edit_file` has since replaced on disk.
    async fn sync_open_documents(&mut self) -> Result<()> {
        let paths: Vec<PathBuf> = self.documents.keys().cloned().collect();
        for path in paths {
            self.sync_document(&path).await?;
        }
        Ok(())
    }

    async fn sync_document(&mut self, path: &Path) -> Result<()> {
        let text = documents::read(&self.workspace, path).await?;
        let sync = &self.capabilities["textDocumentSync"];
        let mode = sync
            .as_u64()
            .or_else(|| sync["change"].as_u64())
            .unwrap_or(0);
        let open_close = sync.is_number() && mode != 0 || sync["openClose"] == true;
        let uri = Self::uri(path)?;
        while self.documents.len() > 32 && !self.documents.contains_key(path) {
            let evicted = self.documents.keys().next().unwrap().clone();
            self.close_document(&evicted)?;
        }
        let existing = self
            .documents
            .get(path)
            .map(|(version, text)| (*version, text.clone()));
        let existed = existing.is_some();
        if existing.as_ref().is_some_and(|(_, old)| old == &text) {
            return Ok(());
        }
        if let Some((version, old)) = existing {
            if mode == 0 {
                return Err(LspError::Unsupported(
                    "The server does not accept saved document changes.".into(),
                ));
            }
            let version = version
                .checked_add(1)
                .ok_or_else(|| LspError::Backend("Document version exhausted.".into()))?;
            let range = (mode == 2)
                .then(|| Range::new(Position::new(0, 0), documents::end(&old, self.encoding())));
            self.socket
                .notify::<notification::DidChangeTextDocument>(
                    lsp_types::DidChangeTextDocumentParams {
                        text_document: lsp_types::VersionedTextDocumentIdentifier {
                            uri: uri.clone(),
                            version,
                        },
                        content_changes: vec![lsp_types::TextDocumentContentChangeEvent {
                            range,
                            range_length: None,
                            text: text.clone(),
                        }],
                    },
                )
                .map_err(|error| LspError::Backend(error.to_string()))?;
            self.documents
                .insert(path.to_path_buf(), (version, text.clone()));
        } else {
            let language_id = match path.extension().and_then(|ext| ext.to_str()) {
                Some("tsx") => "typescriptreact",
                Some("jsx") => "javascriptreact",
                Some("js" | "mjs" | "cjs") => "javascript",
                _ if self.language == Language::Rust => "rust",
                _ if self.language == Language::Python => "python",
                _ if self.language == Language::Go => "go",
                _ if self.language == Language::Swift => "swift",
                _ => "typescript",
            };
            if open_close {
                self.socket
                    .notify::<notification::DidOpenTextDocument>(
                        lsp_types::DidOpenTextDocumentParams {
                            text_document: lsp_types::TextDocumentItem {
                                uri: uri.clone(),
                                language_id: language_id.into(),
                                version: 1,
                                text: text.clone(),
                            },
                        },
                    )
                    .map_err(|error| LspError::Backend(error.to_string()))?;
            }
            self.documents.insert(path.to_path_buf(), (1, text.clone()));
        }
        let save = &self.capabilities["textDocumentSync"]["save"];
        if existed && (save == &Value::Bool(true) || save.is_object()) {
            self.socket
                .notify::<notification::DidSaveTextDocument>(lsp_types::DidSaveTextDocumentParams {
                    text_document: lsp_types::TextDocumentIdentifier { uri },
                    text: (save["includeText"] == true).then_some(text),
                })
                .map_err(|error| LspError::Backend(error.to_string()))?;
        }
        Ok(())
    }

    fn close_document(&mut self, path: &Path) -> Result<()> {
        if self.documents.remove(path).is_some()
            && (self.capabilities["textDocumentSync"]["openClose"] == true
                || self.capabilities["textDocumentSync"].is_number())
        {
            self.socket
                .notify::<notification::DidCloseTextDocument>(
                    lsp_types::DidCloseTextDocumentParams {
                        text_document: lsp_types::TextDocumentIdentifier {
                            uri: Self::uri(path)?,
                        },
                    },
                )
                .map_err(|error| LspError::Backend(error.to_string()))?;
        }
        Ok(())
    }

    fn document_symbol(&self, item: &Value, uri: &Url) -> Result<Symbol> {
        let location = self.location(&json!(uri), &item["selectionRange"])?;
        Ok(Symbol {
            name: item["name"]
                .as_str()
                .ok_or_else(|| LspError::Backend("Missing symbol name".into()))?
                .into(),
            kind: item["kind"]
                .as_u64()
                .ok_or_else(|| LspError::Backend("Missing symbol kind".into()))?
                as u32,
            location,
            children: item["children"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|child| self.document_symbol(child, uri))
                .collect::<Result<_>>()?,
        })
    }

    fn symbol_information(&self, item: &Value) -> Result<Symbol> {
        Ok(Symbol {
            name: item["name"]
                .as_str()
                .ok_or_else(|| LspError::Backend("Missing symbol name".into()))?
                .into(),
            kind: item["kind"]
                .as_u64()
                .ok_or_else(|| LspError::Backend("Missing symbol kind".into()))?
                as u32,
            location: self.location(&item["location"]["uri"], &item["location"]["range"])?,
            children: Vec::new(),
        })
    }

    fn location(&self, uri: &Value, range: &Value) -> Result<Location> {
        let uri: Url = serde_json::from_value(uri.clone())
            .map_err(|error| LspError::Backend(error.to_string()))?;
        let range: Range = serde_json::from_value(range.clone())
            .map_err(|error| LspError::Backend(error.to_string()))?;
        let path = uri.to_file_path().map_err(|_| {
            LspError::Unsupported("The server returned a non-file location.".into())
        })?;
        let external = !crate::paths::is_inside(&self.workspace, &path);
        if external {
            return Ok(Location {
                path,
                line: range.start.line + 1,
                column: range.start.character + 1,
                external: true,
            });
        }
        let saved;
        let text = if let Some((_, overlay)) = self.documents.get(&path) {
            overlay
        } else {
            saved = documents::read_blocking(&path)
                .ok_or_else(|| LspError::Invalid(format!("Cannot read {}.", path.display())))?;
            &saved
        };
        let (line, column) = documents::to_model(text, range.start, self.encoding())?;
        Ok(Location {
            path,
            line,
            column,
            external: false,
        })
    }

    pub(crate) async fn finish(&mut self) {
        if self.alive() {
            let (_owner, cancel) = crate::tools::CancelHandle::new();
            let _ = self
                .request::<request::Shutdown>(Value::Null, Duration::from_secs(2), &cancel)
                .await;
            let _ = self.socket.notify::<notification::Exit>(());
        }
        if tokio::time::timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
        }
        super::unregister_server(self.pid);
        #[cfg(unix)]
        {
            self.group.kill();
            self.group.armed = false;
        }
        self.alive.store(false, Ordering::Release);
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        #[cfg(unix)]
        {
            self.group.kill();
            self.group.armed = false;
        }
        super::unregister_server(self.pid);
    }
}

#[cfg(unix)]
struct GroupGuard {
    pid: u32,
    armed: bool,
}

#[cfg(unix)]
impl GroupGuard {
    fn kill(&self) {
        if self.armed && self.pid != 0 {
            // The server was spawned as its own process group leader.
            unsafe {
                libc::kill(-(self.pid as i32), libc::SIGKILL);
            }
        }
    }
}

#[cfg(unix)]
impl Drop for GroupGuard {
    fn drop(&mut self) {
        self.kill();
    }
}
