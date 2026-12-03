//! Language-server sessions behind the semantic code tools.
//!
//! One process-wide [`Lsp`] owns a server per workspace project. The tools in
//! `tools::code` are thin adapters over it: reads stay read-only, and every
//! server-produced edit passes through the same diff and atomic-write path as
//! the file tools.

mod client;
pub(crate) mod documents;
mod edits;
mod framing;
mod manager;
pub(crate) mod server;

pub(crate) use client::{Action, Data, Location, Query, QueryResult, RenameTarget, Symbol};
pub(crate) use manager::Lsp;
#[cfg(test)]
pub(crate) use server::ServerCommand;

use std::path::Path;

#[tauri::command]
pub(crate) async fn lsp_server_statuses(
    state: tauri::State<'_, crate::SharedState>,
) -> std::result::Result<Vec<manager::ServerStatus>, String> {
    let lsp = state.lsp.clone();
    tauri::async_runtime::spawn_blocking(move || lsp.server_statuses())
        .await
        .map_err(|error| format!("Could not detect language servers: {error}"))
}

/// Languages Oaklet can start a server for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Language {
    Rust,
    TypeScript,
    Python,
    Go,
    Swift,
}

impl Language {
    pub(crate) const ALL: [Self; 5] = [
        Self::Rust,
        Self::TypeScript,
        Self::Python,
        Self::Go,
        Self::Swift,
    ];

    pub(crate) fn for_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Self::TypeScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "swift" => Some(Self::Swift),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::TypeScript => "JavaScript/TypeScript",
            Self::Python => "Python",
            Self::Go => "Go",
            Self::Swift => "Swift",
        }
    }

    /// Files that mark a project root for this language.
    pub(crate) fn manifests(self) -> &'static [&'static str] {
        match self {
            Self::Rust => &["Cargo.toml"],
            Self::TypeScript => &["tsconfig.json", "jsconfig.json", "package.json"],
            Self::Python => &["pyproject.toml", "setup.py", "setup.cfg"],
            Self::Go => &["go.mod"],
            Self::Swift => &["Package.swift", "compile_commands.json"],
        }
    }

    pub(crate) fn default_command(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Rust => ("rust-analyzer", &[]),
            Self::TypeScript => ("typescript-language-server", &["--stdio"]),
            Self::Python => ("pyright-langserver", &["--stdio"]),
            Self::Go => ("gopls", &[]),
            Self::Swift => ("sourcekit-lsp", &[]),
        }
    }

    pub(crate) fn env_suffix(self) -> &'static str {
        match self {
            Self::Rust => "RUST",
            Self::TypeScript => "TYPESCRIPT",
            Self::Python => "PYTHON",
            Self::Go => "GO",
            Self::Swift => "SWIFT",
        }
    }
}

/// Failures a code tool can report without ending the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LspError {
    /// No server binary is installed for this language.
    Unavailable(String),
    /// The server is running but does not implement the request.
    Unsupported(String),
    /// The server is still starting or indexing.
    NotReady(String),
    /// A request or its result was malformed.
    Invalid(String),
    /// The server process failed or exited.
    Backend(String),
    Timeout,
    Cancelled,
}

impl std::fmt::Display for LspError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(message)
            | Self::Unsupported(message)
            | Self::NotReady(message)
            | Self::Invalid(message)
            | Self::Backend(message) => formatter.write_str(message),
            Self::Timeout => formatter.write_str("The language server did not answer in time."),
            Self::Cancelled => formatter.write_str("Cancelled."),
        }
    }
}

impl std::error::Error for LspError {}

pub(crate) type Result<T> = std::result::Result<T, LspError>;

/// Server process ids, so app shutdown can kill process groups that
/// `kill_on_drop` cannot reach.
#[cfg(unix)]
fn servers() -> &'static std::sync::Mutex<std::collections::BTreeSet<u32>> {
    static SERVERS: std::sync::OnceLock<std::sync::Mutex<std::collections::BTreeSet<u32>>> =
        std::sync::OnceLock::new();
    SERVERS.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeSet::new()))
}

pub(crate) fn register_server(pid: u32) {
    #[cfg(unix)]
    {
        if pid != 0 {
            servers().lock().unwrap().insert(pid);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

pub(crate) fn unregister_server(pid: u32) {
    #[cfg(unix)]
    {
        servers().lock().unwrap().remove(&pid);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

/// Kill every language server started by this app process.
pub(crate) fn shutdown_servers() {
    #[cfg(unix)]
    {
        let pids = std::mem::take(&mut *servers().lock().unwrap());
        for pid in pids {
            if pid == 0 {
                continue;
            }
            // The server was spawned as its own process group leader.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGKILL);
            }
        }
    }
}
