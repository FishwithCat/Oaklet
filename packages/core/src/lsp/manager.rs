//! Process-wide registry of language-server sessions, keyed by project.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use tokio::sync::Mutex as AsyncMutex;

use super::{
    Language, LspError, RenameTarget, Result, client::Session, edits::Applied, server,
    server::ServerCommand,
};
use crate::tools::{Cancel, Workspace};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    workspace: PathBuf,
    root: PathBuf,
    language: Language,
}

pub(crate) struct Lsp {
    sessions: AsyncMutex<HashMap<Key, std::sync::Arc<AsyncMutex<Session>>>>,
    overrides: HashMap<Language, ServerCommand>,
    disabled: bool,
    #[cfg(test)]
    startup_ms: AtomicU64,
    #[cfg(test)]
    completed_queries: AtomicU64,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Availability {
    Available,
    NotFound,
    ProjectRelative,
    Disabled,
}

#[derive(Serialize)]
pub(crate) struct ServerStatus {
    language: &'static str,
    program: String,
    availability: Availability,
}

impl Default for Lsp {
    fn default() -> Self {
        Self::new()
    }
}

impl Lsp {
    pub(crate) fn new() -> Self {
        let disabled = std::env::var("OAKLET_LSP").is_ok_and(|value| {
            matches!(value.to_ascii_lowercase().as_str(), "0" | "off" | "false")
        });
        Self {
            sessions: AsyncMutex::new(HashMap::new()),
            overrides: HashMap::new(),
            disabled,
            #[cfg(test)]
            startup_ms: AtomicU64::default(),
            #[cfg(test)]
            completed_queries: AtomicU64::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_commands(overrides: HashMap<Language, ServerCommand>) -> Self {
        Self {
            sessions: AsyncMutex::new(HashMap::new()),
            overrides,
            disabled: false,
            startup_ms: AtomicU64::default(),
            completed_queries: AtomicU64::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn startup_ms(&self) -> u64 {
        self.startup_ms.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn completed_queries(&self) -> u64 {
        self.completed_queries.load(Ordering::Relaxed)
    }

    pub(crate) fn available(&self) -> bool {
        Language::ALL
            .into_iter()
            .any(|language| self.available_for(language))
    }

    pub(crate) fn available_for(&self, language: Language) -> bool {
        !self.disabled
            && self
                .command(language)
                .and_then(ServerCommand::resolve)
                .is_some()
    }

    pub(crate) fn server_statuses(&self) -> Vec<ServerStatus> {
        Language::ALL
            .into_iter()
            .map(|language| {
                let command = self.command(language);
                let program = command.as_ref().map_or_else(
                    || language.default_command().0.to_owned(),
                    |command| command.program.to_string_lossy().into_owned(),
                );
                let availability = if self.disabled {
                    Availability::Disabled
                } else {
                    match command.and_then(ServerCommand::resolve) {
                        Some(command) if command.project_relative() => {
                            Availability::ProjectRelative
                        }
                        Some(_) => Availability::Available,
                        None => Availability::NotFound,
                    }
                };
                ServerStatus {
                    language: language.name(),
                    program,
                    availability,
                }
            })
            .collect()
    }

    fn command(&self, language: Language) -> Option<ServerCommand> {
        self.overrides
            .get(&language)
            .cloned()
            .or_else(|| server::command(language))
    }

    /// Every session for one workspace project.
    async fn session(
        &self,
        workspace: &Workspace,
        path: &Path,
        cancel: &Cancel,
    ) -> Result<std::sync::Arc<AsyncMutex<Session>>> {
        if self.disabled {
            return Err(LspError::Unavailable(
                "The semantic code tools are disabled by OAKLET_LSP.".into(),
            ));
        }
        let language = Language::for_path(path).ok_or_else(|| {
            LspError::Unsupported(format!(
                "No language server is configured for {}.",
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .unwrap_or("this file type")
            ))
        })?;
        let root = project_root(workspace.root(), path, language)?;
        let key = Key {
            workspace: workspace.root().to_path_buf(),
            root: root.clone(),
            language,
        };
        let mut sessions = self.sessions.lock().await;
        if let Some(session) = sessions.get(&key) {
            if session.lock().await.alive() {
                return Ok(session.clone());
            }
            sessions.remove(&key);
        }
        let command = self
            .command(language)
            .and_then(ServerCommand::resolve)
            .ok_or_else(|| {
                let (program, _) = language.default_command();
                LspError::Unavailable(format!(
                    "{} is not installed, so {} semantic tools are unavailable. Install `{program}` or set OAKLET_LSP_{}.",
                    program,
                    language.name(),
                    language.env_suffix()
                ))
            })?;
        #[cfg(test)]
        let started = std::time::Instant::now();
        let session = Session::start(workspace.root(), &root, language, &command, cancel).await;
        #[cfg(test)]
        self.startup_ms
            .fetch_add(started.elapsed().as_millis() as u64, Ordering::Relaxed);
        let session = std::sync::Arc::new(AsyncMutex::new(session?));
        sessions.insert(key, session.clone());
        Ok(session)
    }

    pub(crate) async fn query(
        &self,
        workspace: &Workspace,
        path: &Path,
        query: super::client::Query,
        limit: usize,
        cancel: &Cancel,
    ) -> Result<super::client::QueryResult> {
        let session = self.session(workspace, path, cancel).await?;
        let mut session = session.lock().await;
        let result = session.query(path, &query, limit, cancel).await;
        #[cfg(test)]
        if result.is_ok() {
            self.completed_queries.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    pub(crate) async fn rename(
        &self,
        workspace: &Workspace,
        path: &Path,
        target: RenameTarget<'_>,
        new_name: &str,
        cancel: &Cancel,
    ) -> Result<Applied> {
        let session = self.session(workspace, path, cancel).await?;
        let mut session = session.lock().await;
        let edit = session.rename(path, target, new_name, cancel).await?;
        let applied = super::edits::apply(
            workspace,
            edit,
            session.encoding(),
            session.open_documents(),
        )?;
        session.sync_paths(&applied.paths).await;
        Ok(applied)
    }

    pub(crate) async fn actions(
        &self,
        workspace: &Workspace,
        path: &Path,
        range: (u32, u32, u32, u32),
        only: Option<&str>,
        cancel: &Cancel,
    ) -> Result<Vec<super::client::Action>> {
        let session = self.session(workspace, path, cancel).await?;
        let mut session = session.lock().await;
        session.actions(path, range, only, cancel).await
    }

    pub(crate) async fn apply_action(
        &self,
        workspace: &Workspace,
        path: &Path,
        range: (u32, u32, u32, u32),
        only: Option<&str>,
        title: &str,
        cancel: &Cancel,
    ) -> Result<Applied> {
        let session = self.session(workspace, path, cancel).await?;
        let mut session = session.lock().await;
        let edits = session
            .apply_action(path, range, only, title, cancel)
            .await?;
        let mut applied = Applied::default();
        for edit in edits {
            let next = super::edits::apply(
                workspace,
                edit,
                session.encoding(),
                session.open_documents(),
            )?;
            applied.edits += next.edits;
            applied.paths.extend(next.paths);
            applied.diffs.extend(next.diffs);
        }
        session.sync_paths(&applied.paths).await;
        Ok(applied)
    }

    /// Stop every server belonging to a workspace whose last window closed.
    pub(crate) async fn close_workspace(&self, workspace: &Path) {
        let closed: Vec<_> = {
            let mut sessions = self.sessions.lock().await;
            let keys: Vec<_> = sessions
                .keys()
                .filter(|key| key.workspace == workspace)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| sessions.remove(&key))
                .collect()
        };
        for session in closed {
            session.lock().await.finish().await;
        }
    }
}

/// Nearest project manifest inside the workspace, with a fallback for JS/TS
/// because tsserver can infer projects for standalone files.
fn project_root(workspace: &Path, path: &Path, language: Language) -> Result<PathBuf> {
    let mut directory = path
        .parent()
        .ok_or_else(|| LspError::Invalid("The file has no parent directory.".into()))?;
    loop {
        if language
            .manifests()
            .iter()
            .any(|manifest| directory.join(manifest).is_file())
        {
            return Ok(directory.to_path_buf());
        }
        if directory == workspace {
            break;
        }
        match directory.parent() {
            Some(parent) if parent.starts_with(workspace) => directory = parent,
            _ => break,
        }
    }
    if directory == workspace && language == Language::TypeScript {
        return Ok(workspace.to_path_buf());
    }
    Err(LspError::Unavailable(format!(
        "No {} project was found above {}. Expected one of: {}.",
        language.name(),
        path.display(),
        language.manifests().join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::lsp::client::{Data, Query};
    use crate::tools::test_support::temp_root;
    use crate::tools::{CancelHandle, Workspace};

    fn fake() -> (Lsp, Cancel, CancelHandle) {
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lsp/fake_server.py");
        let command = ServerCommand {
            program: server::find_program("python3").expect("python3"),
            args: vec![script.to_string_lossy().into_owned()],
        };
        let lsp = Lsp::with_commands(HashMap::from([(Language::Rust, command)]));
        let (owner, cancel) = CancelHandle::new();
        (lsp, cancel, owner)
    }

    fn project(tag: &str) -> (Workspace, PathBuf) {
        let root = temp_root(tag);
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("lib.rs"),
            "fn old_name() {}\nfn caller() { old_name(); }\n",
        )
        .unwrap();
        (Workspace::new(root.to_str().unwrap()).unwrap(), root)
    }

    #[test]
    fn reports_server_availability_for_supported_languages() {
        let root = temp_root("lsp-availability");
        let mut lsp = Lsp::with_commands(HashMap::from([
            (
                Language::Rust,
                ServerCommand {
                    program: std::env::current_exe().unwrap(),
                    args: vec![],
                },
            ),
            (
                Language::Go,
                ServerCommand {
                    program: root.join("gopls"),
                    args: vec![],
                },
            ),
            (
                Language::TypeScript,
                ServerCommand {
                    program: PathBuf::from("./node_modules/.bin/typescript-language-server"),
                    args: vec![],
                },
            ),
        ]));

        let statuses = lsp.server_statuses();
        assert_eq!(statuses.len(), Language::ALL.len());
        let availability = |language: Language| {
            &statuses
                .iter()
                .find(|status| status.language == language.name())
                .unwrap()
                .availability
        };
        assert_eq!(availability(Language::Rust), &Availability::Available);
        assert_eq!(availability(Language::Go), &Availability::NotFound);
        assert_eq!(
            availability(Language::TypeScript),
            &Availability::ProjectRelative
        );

        lsp.disabled = true;
        assert!(!lsp.available());
        assert!(
            lsp.server_statuses()
                .iter()
                .all(|status| status.availability == Availability::Disabled)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn javascript_and_typescript_use_jsconfig_or_the_workspace_root() {
        let root = temp_root("lsp-js-ts-root");
        let project = root.join("app");
        std::fs::create_dir(&project).unwrap();
        for file in [
            "script.mjs",
            "script.cjs",
            "script.js",
            "view.jsx",
            "main.ts",
            "main.mts",
            "main.cts",
            "view.tsx",
        ] {
            let path = project.join(file);
            let language = Language::for_path(&path).unwrap();
            assert_eq!(language, Language::TypeScript);
            assert_eq!(project_root(&root, &path, language).unwrap(), root);
        }
        std::fs::write(root.join("package.json"), "{}").unwrap();
        std::fs::write(project.join("jsconfig.json"), "{}").unwrap();
        assert_eq!(
            project_root(&root, &project.join("script.js"), Language::TypeScript).unwrap(),
            project
        );
        assert!(project_root(&root, &project.join("lib.rs"), Language::Rust).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn swift_uses_the_nearest_package_or_compilation_database() {
        let root = temp_root("lsp-swift-root");
        let project = root.join("app");
        std::fs::create_dir(&project).unwrap();
        let file = project.join("main.swift");
        let language = Language::for_path(&file).unwrap();
        assert_eq!(language, Language::Swift);
        std::fs::write(root.join("Package.swift"), "").unwrap();
        assert_eq!(project_root(&root, &file, language).unwrap(), root);
        std::fs::write(project.join("compile_commands.json"), "[]").unwrap();
        assert_eq!(project_root(&root, &file, language).unwrap(), project);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires SourceKit-LSP and a Swift toolchain; run manually"]
    async fn sourcekit_lsp_renames_a_real_swift_package() {
        let root = temp_root("lsp-real-swift");
        std::fs::write(
            root.join("Package.swift"),
            "// swift-tools-version: 5.9\nimport PackageDescription\nlet package = Package(name: \"Fixture\", targets: [.target(name: \"Fixture\")])\n",
        )
        .unwrap();
        let sources = root.join("Sources/Fixture");
        std::fs::create_dir_all(&sources).unwrap();
        let file = sources.join("Fixture.swift");
        std::fs::write(&file, "func oldName() {}\nfunc caller() { oldName() }\n").unwrap();
        let workspace = Workspace::new(root.to_str().unwrap()).unwrap();
        let lsp = Lsp::new();
        let (_owner, cancel) = CancelHandle::new();

        let definition = lsp
            .query(
                &workspace,
                &file,
                Query::Definition {
                    line: 2,
                    column: 17,
                },
                50,
                &cancel,
            )
            .await
            .unwrap();
        let Data::Locations(locations) = definition.data else {
            panic!("expected locations");
        };
        assert_eq!(locations[0].path, file);
        assert_eq!(locations[0].line, 1);

        let applied = lsp
            .rename(
                &workspace,
                &file,
                RenameTarget::Symbol("oldName"),
                "newName",
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(applied.edits, 2);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "func newName() {}\nfunc caller() { newName() }\n"
        );
        lsp.close_workspace(workspace.root()).await;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires typescript-language-server and a TypeScript installation with tsserver"]
    async fn typescript_language_server_renames_across_javascript_and_typescript() {
        let root = temp_root("lsp-real-js-ts");
        let javascript = root.join("math.js");
        let typescript = root.join("main.ts");
        std::fs::write(
            root.join("jsconfig.json"),
            r#"{"compilerOptions":{"allowJs":true}}"#,
        )
        .unwrap();
        std::fs::write(&javascript, "export function oldName() { return 1; }\n").unwrap();
        std::fs::write(
            &typescript,
            "import { oldName } from './math.js';\noldName();\n",
        )
        .unwrap();
        let workspace = Workspace::new(root.to_str().unwrap()).unwrap();
        let lsp = Lsp::new();
        let (_owner, cancel) = CancelHandle::new();

        let definition = lsp
            .query(
                &workspace,
                &typescript,
                Query::Definition { line: 2, column: 1 },
                50,
                &cancel,
            )
            .await
            .unwrap();
        let Data::Locations(locations) = definition.data else {
            panic!("expected locations");
        };
        assert_eq!(locations[0].path, javascript);

        let applied = lsp
            .rename(
                &workspace,
                &javascript,
                RenameTarget::Symbol("oldName"),
                "newName",
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(applied.edits, 3);
        assert_eq!(
            std::fs::read_to_string(&javascript).unwrap(),
            "export function newName() { return 1; }\n"
        );
        assert_eq!(
            std::fs::read_to_string(&typescript).unwrap(),
            "import { newName } from './math.js';\nnewName();\n"
        );
        lsp.close_workspace(workspace.root()).await;
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn lists_symbols_and_retries_references_when_content_is_modified() {
        let (lsp, cancel, _owner) = fake();
        let (workspace, root) = project("lsp-query");
        let file = root.join("lib.rs");
        let symbols = tokio::time::timeout(
            Duration::from_secs(10),
            lsp.query(&workspace, &file, Query::Symbols, 50, &cancel),
        )
        .await
        .unwrap()
        .unwrap();
        let Data::Symbols(symbols) = symbols.data else {
            panic!("expected symbols");
        };
        assert!(symbols.iter().any(|symbol| symbol.name == "old_name"));

        let references = lsp
            .query(
                &workspace,
                &file,
                Query::References { line: 1, column: 4 },
                50,
                &cancel,
            )
            .await
            .unwrap();
        let Data::Locations(locations) = references.data else {
            panic!("expected locations");
        };
        assert_eq!(locations.len(), 1);
        assert_eq!((locations[0].line, locations[0].column), (2, 15));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rename_uses_the_server_edit_and_updates_the_overlay() {
        let (lsp, cancel, _owner) = fake();
        let (workspace, root) = project("lsp-rename");
        let file = root.join("lib.rs");
        let applied = tokio::time::timeout(
            Duration::from_secs(10),
            lsp.rename(
                &workspace,
                &file,
                RenameTarget::Position {
                    line: 1,
                    column: 4,
                    symbol: None,
                },
                "new_name",
                &cancel,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(applied.edits, 2);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "fn new_name() {}\nfn caller() { new_name(); }\n"
        );
        // The overlay was refreshed, so a follow-up query sees the new name.
        let symbols = lsp
            .query(&workspace, &file, Query::Symbols, 50, &cancel)
            .await
            .unwrap();
        let Data::Symbols(symbols) = symbols.data else {
            panic!("expected symbols");
        };
        assert!(symbols.iter().any(|symbol| symbol.name == "new_name"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn applies_an_edit_action_and_a_server_command_action() {
        let (lsp, cancel, _owner) = fake();
        let (workspace, root) = project("lsp-actions");
        let file = root.join("lib.rs");
        let actions = lsp
            .actions(&workspace, &file, (1, 1, 1, 3), None, &cancel)
            .await
            .unwrap();
        assert!(actions.iter().any(|action| action.title == "Insert marker"));
        assert!(
            actions
                .iter()
                .any(|action| action.title == "Run fake command")
        );

        let applied = lsp
            .apply_action(
                &workspace,
                &file,
                (1, 1, 1, 3),
                None,
                "Insert marker",
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(applied.edits, 1);
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .starts_with("// marker\n")
        );

        let applied = lsp
            .apply_action(
                &workspace,
                &file,
                (1, 1, 1, 3),
                None,
                "Run fake command",
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(applied.edits, 1);
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .starts_with("// from command\n")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires rust-analyzer on PATH; run manually"]
    async fn rust_analyzer_renames_a_real_crate() {
        let root = temp_root("lsp-real-rename");
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn old_name() {}\npub fn caller() { old_name(); }\n",
        )
        .unwrap();
        let workspace = Workspace::new(root.to_str().unwrap()).unwrap();
        let lsp = Lsp::new();
        let (owner, cancel) = CancelHandle::new();
        let _owner = owner;
        let applied = tokio::time::timeout(
            Duration::from_secs(120),
            lsp.rename(
                &workspace,
                &root.join("src/lib.rs"),
                RenameTarget::Symbol("old_name"),
                "new_name",
                &cancel,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(applied.edits, 2);
        assert!(
            std::fs::read_to_string(root.join("src/lib.rs"))
                .unwrap()
                .contains("new_name")
        );
        crate::lsp::shutdown_servers();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rename_refreshes_open_overlays_before_requesting_edits() {
        let (lsp, cancel, _owner) = fake();
        let root = temp_root("lsp-rename-stale-overlay");
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("lib.rs"),
            "fn old_name() {}\nfn caller() { old_name(); }\n",
        )
        .unwrap();
        let other = root.join("other.rs");
        std::fs::write(&other, "fn other() { old_name(); }\n").unwrap();
        let workspace = Workspace::new(root.to_str().unwrap()).unwrap();

        // A query opens other.rs as an overlay in the server.
        lsp.query(&workspace, &other, Query::Symbols, 50, &cancel)
            .await
            .unwrap();
        // An ordinary editor then moves its reference on disk.
        std::fs::write(
            &other,
            "// padding padding padding\nfn other() { old_name(); }\n",
        )
        .unwrap();

        let applied = tokio::time::timeout(
            Duration::from_secs(10),
            lsp.rename(
                &workspace,
                &root.join("lib.rs"),
                RenameTarget::Position {
                    line: 1,
                    column: 4,
                    symbol: None,
                },
                "new_name",
                &cancel,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(applied.edits, 3);
        assert_eq!(
            std::fs::read_to_string(root.join("lib.rs")).unwrap(),
            "fn new_name() {}\nfn caller() { new_name(); }\n"
        );
        assert_eq!(
            std::fs::read_to_string(&other).unwrap(),
            "// padding padding padding\nfn other() { new_name(); }\n"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
