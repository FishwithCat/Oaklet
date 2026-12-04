//! Semantic code tools backed by a language server.
//!
//! Reads answer "where is this symbol bound"; writes hand the edit to the
//! server and apply the returned `WorkspaceEdit` through the file tools'
//! diff and atomic-write path.

mod explore;
pub(super) mod extract;

pub(super) use explore::ExploreContext;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::tool::parse_args;
use super::{Tool, ToolAccess, ToolContext, ToolError, ToolOutput, ToolRegistry};
use crate::lsp::{Lsp, LspError, RenameTarget};

pub(crate) fn register(registry: &mut ToolRegistry, lsp: Arc<Lsp>) {
    if !lsp.available() {
        return;
    }
    for name in ["code_rename", "code_action"] {
        registry.push(Box::new(CodeTool {
            name,
            lsp: lsp.clone(),
        }));
    }
}

struct CodeTool {
    name: &'static str,
    lsp: Arc<Lsp>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    line: Option<u32>,
    column: Option<u32>,
    end_line: Option<u32>,
    end_column: Option<u32>,
    symbol: Option<String>,
    new_name: Option<String>,
    kind: Option<String>,
    title: Option<String>,
}

impl Tool for CodeTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &'static str {
        match self.name {
            "code_rename" => {
                "Rename a symbol and its bound references. Supply the declaration file and either symbol or line and column."
            }
            _ => "List or apply LSP code actions at a position or selection.",
        }
    }

    fn parameters(&self) -> Value {
        let mut properties = json!({
            "path": {"type": "string", "minLength": 1, "description": "Source file, relative to the workspace."}
        });
        let mut required = vec!["path"];
        properties["line"] = json!({
            "type": "integer", "minimum": 1,
            "description": "1-based line, as returned by explore_context."
        });
        properties["column"] = json!({
            "type": "integer", "minimum": 1,
            "description": "1-based Unicode character column of the symbol."
        });
        match self.name {
            "code_rename" => {
                properties["symbol"] = json!({
                    "type": "string", "minLength": 1,
                    "description": "Current declaration name. If given with a position, that position must start on this name."
                });
                properties["new_name"] = json!({
                    "type": "string", "minLength": 1, "maxLength": 256,
                    "description": "New symbol name."
                });
                required.push("new_name");
            }
            _ => {
                required.extend(["line", "column"]);
                properties["end_line"] = json!({
                    "type": "integer", "minimum": 1,
                    "description": "Optional last line of the selection; defaults to line."
                });
                properties["end_column"] = json!({
                    "type": "integer", "minimum": 1,
                    "description": "Optional last column of the selection; defaults to column."
                });
                properties["kind"] = json!({
                    "type": "string",
                    "description": "Action kind filter (e.g. refactor.inline)."
                });
                properties["title"] = json!({
                    "type": "string",
                    "description": "Exact title to apply. Omit to list actions."
                });
            }
        }
        json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
    }

    fn guidance(&self) -> &'static str {
        match self.name {
            "code_rename" => {
                "Use code_rename first for a symbol rename when its declaration file and name are known. Resolve ambiguous names with explore_context and pass the declaration's position. Check documentation, strings and generated uses for follow-up edits."
            }
            "code_action" => {
                "For a refactor on a known selection, list code_action results there, then apply a matching action by its exact title and range. Use source edits if no action fits."
            }
            _ => "",
        }
    }

    fn summary(&self, args: &Value) -> String {
        let path = args["path"].as_str().unwrap_or_default();
        match (args["line"].as_u64(), args["column"].as_u64()) {
            (Some(line), Some(column)) => format!("{path}:{line}:{column}"),
            _ => match args["symbol"].as_str() {
                Some(symbol) => format!("{path} ({symbol})"),
                None => path.into(),
            },
        }
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Execute
    }

    fn timeout(&self) -> Option<Duration> {
        Some(Duration::from_secs(120))
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { self.run(ctx, args).await })
    }
}

impl CodeTool {
    async fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        let args: Args = parse_args(args)?;
        let path = ctx
            .workspace
            .resolve(&args.path)
            .map_err(ToolError::Failed)?;
        if !path.is_file() {
            return Err(ToolError::Failed(format!("Not a file: {}", args.path)));
        }
        match self.name {
            "code_rename" => {
                let new_name = args.new_name.as_deref().unwrap_or_default().trim();
                if new_name.is_empty() {
                    return Err(ToolError::InvalidArguments(
                        "new_name must not be empty.".into(),
                    ));
                }
                if new_name.chars().any(|c| c.is_control()) {
                    return Err(ToolError::InvalidArguments(
                        "new_name must not contain control characters.".into(),
                    ));
                }
                let applied = self
                    .lsp
                    .rename(
                        &ctx.workspace,
                        &path,
                        rename_target(&args)?,
                        new_name,
                        &ctx.cancel,
                    )
                    .await
                    .map_err(failure)?;
                if applied.edits == 0 {
                    return Ok(ToolOutput::text("The language server returned no edits."));
                }
                let output = format!(
                    "Renamed to {new_name}: {} edit(s) across {} file(s).\n{}",
                    applied.edits,
                    applied.paths.len(),
                    edit_scope(&ctx.workspace, &applied.paths),
                );
                Ok(ToolOutput::with_diffs(output, applied.diffs))
            }
            _ => {
                let (line, column) = position(&args)?;
                let end_line = args.end_line.unwrap_or(line);
                let end_column = args.end_column.unwrap_or(column);
                let range = (line, column, end_line, end_column);
                match args
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                {
                    None => {
                        let actions = self
                            .lsp
                            .actions(
                                &ctx.workspace,
                                &path,
                                range,
                                args.kind.as_deref(),
                                &ctx.cancel,
                            )
                            .await
                            .map_err(failure)?;
                        Ok(ToolOutput::text(render_actions(
                            &args.path, line, column, &actions,
                        )))
                    }
                    Some(title) => {
                        let applied = self
                            .lsp
                            .apply_action(
                                &ctx.workspace,
                                &path,
                                range,
                                args.kind.as_deref(),
                                title,
                                &ctx.cancel,
                            )
                            .await
                            .map_err(failure)?;
                        let output = format!(
                            "Applied {title:?}: {} edit(s) across {} file(s).\n{}",
                            applied.edits,
                            applied.paths.len(),
                            edit_scope(&ctx.workspace, &applied.paths),
                        );
                        Ok(ToolOutput::with_diffs(output, applied.diffs))
                    }
                }
            }
        }
    }
}

fn rename_target(args: &Args) -> Result<RenameTarget<'_>, ToolError> {
    let symbol = args.symbol.as_deref().map(str::trim);
    if let Some(name) = symbol {
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err(ToolError::InvalidArguments(
                "Supply a non-empty symbol name.".into(),
            ));
        }
        if args.line.is_none() && args.column.is_none() {
            return Ok(RenameTarget::Symbol(name));
        }
    }
    let (line, column) = position(args)?;
    Ok(RenameTarget::Position {
        line,
        column,
        symbol,
    })
}

fn edit_scope(workspace: &super::Workspace, paths: &[std::path::PathBuf]) -> String {
    match paths {
        [] => return "No files changed.".into(),
        [path] => return format!("Changed file: {}.", workspace.relative(path).display()),
        _ => {}
    }
    if paths.len() <= 32 {
        let files = paths
            .iter()
            .map(|path| workspace.relative(path).display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        if files.len() <= 1024 {
            return format!("Changed files: {files}.");
        }
    }
    let mut directories = BTreeMap::new();
    for path in paths {
        let path = workspace.relative(path);
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        *directories.entry(parent.to_path_buf()).or_insert(0) += 1;
    }
    let mut scope = directories
        .iter()
        .take(12)
        .map(|(directory, count)| format!("{} ({count})", directory.display()))
        .collect::<Vec<_>>()
        .join(", ");
    if directories.len() > 12 {
        let _ = write!(scope, ", {} more directories", directories.len() - 12);
    }
    format!("Changed files by directory: {scope}.")
}

fn position(args: &Args) -> Result<(u32, u32), ToolError> {
    let line = args.line.unwrap_or(0);
    let column = args.column.unwrap_or(0);
    if line == 0 || column == 0 {
        return Err(ToolError::InvalidArguments(
            "line and column are 1-based and must be at least 1.".into(),
        ));
    }
    Ok((line, column))
}

fn failure(error: LspError) -> ToolError {
    match error {
        LspError::Cancelled => ToolError::Cancelled,
        LspError::Timeout => ToolError::Failed(
            "The language server did not answer in time. It may still be indexing; retry in a moment."
                .into(),
        ),
        LspError::Invalid(message) => ToolError::InvalidArguments(message),
        other => ToolError::Failed(other.to_string()),
    }
}

fn render_actions(path: &str, line: u32, column: u32, actions: &[crate::lsp::Action]) -> String {
    if actions.is_empty() {
        return format!(
            "No code actions are available at {path}:{line}:{column}. Save the file, place the cursor inside a function or select the code to refactor."
        );
    }
    let mut output = format!("Code actions at {path}:{line}:{column}:\n");
    for action in actions {
        let _ = write!(output, "- title = {:?}", action.title);
        if let Some(kind) = &action.kind {
            let _ = write!(output, " | kind = {kind}");
        }
        if action.preferred {
            output.push_str(" | preferred");
        }
        output.push('\n');
    }
    output.push_str(
        "To apply an action, pass its title with the same position, selection and kind filter.\n",
    );
    output
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::lsp::{Language, ServerCommand};
    use crate::tools::test_support::{Allow, context};

    fn fake_lsp(language: Language) -> Option<Arc<Lsp>> {
        let python = crate::lsp::server::find_program("python3")?;
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lsp/fake_server.py");
        Some(Arc::new(Lsp::with_commands(HashMap::from([(
            language,
            ServerCommand {
                program: python,
                args: vec![script.to_string_lossy().into_owned()],
            },
        )]))))
    }

    fn fixture(
        tag: &str,
    ) -> Option<(
        Arc<Lsp>,
        crate::tools::ToolContext,
        PathBuf,
        crate::tools::CancelHandle,
    )> {
        let lsp = fake_lsp(Language::Rust)?;
        let (ctx, root, owner) = context(tag);
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "fn old_name() {}\nfn caller() { old_name(); }\n",
        )
        .unwrap();
        Some((lsp, ctx, root, owner))
    }

    #[tokio::test]
    async fn rename_tool_checks_the_name_at_a_supplied_position() {
        let Some((lsp, ctx, root, _owner)) = fixture("code-rename-tool") else {
            return;
        };
        let tool = CodeTool {
            name: "code_rename",
            lsp,
        };
        let wrong_symbol = tool
            .execute(
                &ctx,
                json!({"path": "src/lib.rs", "line": 1, "column": 4, "symbol": "caller", "new_name": "new_name"}),
            )
            .await
            .unwrap_err();
        assert!(
            wrong_symbol
                .to_string()
                .contains("Expected the first character")
        );
        assert_eq!(
            std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "fn old_name() {}\nfn caller() { old_name(); }\n"
        );
        let output = tool
            .execute(
                &ctx,
                json!({"path": "src/lib.rs", "line": 1, "column": 4, "symbol": "old_name", "new_name": "new_name"}),
            )
            .await
            .unwrap();
        assert!(output.text.contains("2 edit(s)"), "{}", output.text);
        assert!(output.text.contains("Changed file: src/lib.rs."));
        assert_eq!(output.diffs.len(), 1);
        assert_eq!(
            std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "fn new_name() {}\nfn caller() { new_name(); }\n"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn edit_scope_lists_compact_paths_and_groups_large_edits() {
        let (ctx, root, _owner) = context("edit-scope");
        let paths = [root.join("api/src/lib.rs"), root.join("core/src/lib.rs")];
        assert_eq!(
            edit_scope(&ctx.workspace, &paths),
            "Changed files: api/src/lib.rs, core/src/lib.rs."
        );
        let long_paths: Vec<_> = (0..20)
            .map(|index| {
                root.join("core/src")
                    .join(format!("{}_{index}.rs", "a".repeat(64)))
            })
            .collect();
        assert_eq!(
            edit_scope(&ctx.workspace, &long_paths),
            "Changed files by directory: core/src (20)."
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn rename_by_name_updates_the_unique_declaration_and_refuses_ambiguity() {
        let Some((lsp, ctx, root, _owner)) = fixture("code-rename-named") else {
            return;
        };
        let path = root.join("src/lib.rs");
        let source = "mod a { fn shared() {} }\nmod b { fn shared() {} }\nfn old_name() {}\nfn caller() { old_name(); }\n";
        std::fs::write(&path, source).unwrap();
        let tool = CodeTool {
            name: "code_rename",
            lsp,
        };
        let ambiguous = tool
            .execute(
                &ctx,
                json!({"path": "src/lib.rs", "symbol": "shared", "new_name": "new_name"}),
            )
            .await
            .unwrap_err();
        assert!(ambiguous.to_string().contains("Multiple declarations"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        let outcome = tool
            .execute(
                &ctx,
                json!({"path": "src/lib.rs", "symbol": "old_name", "new_name": "new_name"}),
            )
            .await
            .unwrap();
        assert!(outcome.text.contains("2 edit(s)"), "{}", outcome.text);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            source.replace("old_name", "new_name")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn symbol_and_action_tools_render_model_positions() {
        let Some((lsp, ctx, root, _owner)) = fixture("code-symbol-tool") else {
            return;
        };
        let symbols = ExploreContext(Some(lsp.clone()));
        let output = symbols
            .execute(&ctx, json!({"path": "src/lib.rs"}))
            .await
            .unwrap();
        assert!(
            output.text.contains("old_name [function]"),
            "{}",
            output.text
        );
        assert!(output.text.contains(":1:4"), "{}", output.text);

        let actions = CodeTool {
            name: "code_action",
            lsp: lsp.clone(),
        };
        let listed = actions
            .execute(&ctx, json!({"path": "src/lib.rs", "line": 1, "column": 1}))
            .await
            .unwrap();
        assert!(
            listed
                .text
                .contains("title = \"Insert marker\" | kind = refactor.rewrite"),
            "{}",
            listed.text
        );

        let applied = actions
            .execute(
                &ctx,
                json!({"path": "src/lib.rs", "line": 1, "column": 1, "title": "Insert marker"}),
            )
            .await
            .unwrap();
        assert_eq!(applied.diffs.len(), 1);
        assert!(
            std::fs::read_to_string(root.join("src/lib.rs"))
                .unwrap()
                .starts_with("// marker\n")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explore_prefers_lsp_for_names_and_positions() {
        let Some((lsp, ctx, root, _owner)) = fixture("explore-context") else {
            return;
        };
        std::fs::write(
            root.join("src/call.rs"),
            "fn run() { old_name(); old_name(); }\n",
        )
        .unwrap();
        std::fs::write(root.join("src/extra.rs"), "fn run() { old_name(); }\n").unwrap();
        let registry = ToolRegistry::new_with_lsp(Some(lsp));
        for name in ["grep", "code_symbols", "code_definition", "code_references"] {
            assert!(registry.get(name).is_none(), "{name}");
        }
        let query = json!({"query": "old_name", "path": "src/call.rs"});
        let definition = registry
            .execute(&ctx, &Allow, "explore_context", "definition", query.clone())
            .await;
        assert!(definition.ok, "{}", definition.output);
        assert!(
            definition
                .output
                .contains("LSP definitions: 1 in 1 file(s).")
        );
        assert!(
            definition
                .output
                .contains("src/lib.rs (1):\n  1:4 | fn old_name() {}")
        );

        let references = registry
            .execute(
                &ctx,
                &Allow,
                "explore_context",
                "references",
                json!({"query": "old_name", "path": "src/lib.rs", "references": true, "limit": 2}),
            )
            .await;
        assert!(references.ok, "{}", references.output);
        assert!(
            references
                .output
                .contains("LSP definitions: 1 in 1 file(s).")
        );
        assert!(
            references
                .output
                .contains("LSP references: 4 in 3 file(s).")
        );
        assert!(
            references
                .output
                .contains("src/call.rs (2):\n  1:12 | fn run()")
        );
        assert!(
            references
                .output
                .contains("src/extra.rs (1):\n  1:12 | fn run()")
        );
        assert!(
            references
                .output
                .contains("Showing 2 of 4 across 2 of 3 file(s).")
        );

        for args in [
            json!({"query": "old_name", "references": true}),
            json!({"query": "old_name", "intent": "references"}),
            json!({"query": "crate::old_name", "intent": "references", "references": true}),
            json!({"intent": "references"}),
        ] {
            let mut args = args;
            args["path"] = json!("src/lib.rs");
            args["line"] = json!(1);
            args["column"] = json!(4);
            let positioned = registry
                .execute(&ctx, &Allow, "explore_context", "position", args)
                .await;
            assert!(positioned.ok, "{}", positioned.output);
            assert!(
                positioned
                    .output
                    .contains("LSP references: 4 in 3 file(s)."),
                "{}",
                positioned.output
            );
        }
        let positioned_definition = registry
            .execute(
                &ctx,
                &Allow,
                "explore_context",
                "position-definition",
                json!({"query": "crate::old_name", "path": "src/call.rs", "line": 1, "column": 12, "intent": "definitions"}),
            )
            .await;
        assert!(positioned_definition.ok, "{}", positioned_definition.output);
        assert!(
            positioned_definition
                .output
                .contains("LSP definitions: 1 in 1 file(s).")
        );

        let mismatch = registry
            .execute(
                &ctx,
                &Allow,
                "explore_context",
                "mismatch",
                json!({"query": "crate::caller", "path": "src/lib.rs", "line": 1, "column": 4, "intent": "references"}),
            )
            .await;
        assert!(!mismatch.ok);
        assert!(
            mismatch
                .output
                .contains("Expected \"caller\" at src/lib.rs:1:4")
        );

        let mut text_query = query;
        text_query["mode"] = json!("files");
        let matches = registry
            .execute(&ctx, &Allow, "explore_context", "text", text_query)
            .await;
        assert!(matches.ok, "{}", matches.output);
        assert_eq!(matches.output, "1 file(s) match:\nsrc/call.rs");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explore_shows_distinct_declarations_before_expanding_ambiguous_references() {
        let Some((lsp, ctx, root, _owner)) = fixture("explore-ambiguous") else {
            return;
        };
        std::fs::write(root.join("src/a.rs"), "struct Shared;\n").unwrap();
        std::fs::write(root.join("src/b.rs"), "enum Shared {}\n").unwrap();
        let tool = ExploreContext(Some(lsp));
        let output = tool
            .execute(&ctx, json!({"query": "Shared", "references": true}))
            .await
            .unwrap()
            .text;
        assert!(output.contains("Multiple definitions match."));
        assert!(output.contains("src/a.rs (1):\n  1:8 | struct Shared;"));
        assert!(output.contains("src/b.rs (1):\n  1:6 | enum Shared {}"));
        assert!(!output.contains("LSP references:"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explore_groups_qualified_rust_definitions_without_guessing_reference_bindings() {
        let (ctx, root, _owner) = context("explore-grouped-rust");
        std::fs::write(
            root.join("src.rs"),
            "struct Printer;\nimpl Printer { fn print(&self) {} }\nfn print() {}\n",
        )
        .unwrap();
        let tool = ExploreContext(None);
        let output = tool
            .execute(
                &ctx,
                json!({"query": "What references Printer::print?", "intent": "references"}),
            )
            .await
            .unwrap()
            .text;
        assert!(
            output.contains("Definition src.rs:2:19 — Printer::print"),
            "{output}"
        );
        assert!(output.contains("Bound references unavailable"), "{output}");
        assert_eq!(output.matches("Definition ").count(), 1, "{output}");
        assert!(
            tool.execute(
                &ctx,
                json!({"query": "print", "intent": "references", "mode": "count"}),
            )
            .await
            .is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explore_ranks_behavior_with_scope_and_fresh_source_without_lsp() {
        let (ctx, root, _owner) = context("explore-behavior");
        let source = concat!(
            "// Keep pending work until the timer fires.\n",
            "export function retryAfterTimeout() { return scheduleWork(); }\n",
            "export function getTimeout() { return 30; }\n",
        );
        std::fs::create_dir(root.join("queue")).unwrap();
        std::fs::write(root.join("queue/worker.ts"), source).unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.ts\n").unwrap();
        std::fs::write(root.join("ignored.ts"), source).unwrap();
        std::fs::write(
            root.join("unrelated.rs"),
            "fn pending_work_timer_timeout() {}\n",
        )
        .unwrap();

        let tool = ExploreContext(None);
        let args = json!({"query": "Where is pending work kept until a timer fires after a timeout?",
            "include": "*.ts", "limit": 1});
        let result = tool.execute(&ctx, args.clone()).await.unwrap();
        assert!(
            result.text.contains("Candidate queue/worker.ts:2:17"),
            "{}",
            result.text
        );
        assert!(result.text.contains("L1 | // Keep pending work"));
        assert_eq!(result.text.matches("\nCandidate ").count(), 1);
        assert!(result.diffs.is_empty());

        for intent in ["candidates", "definitions", "references"] {
            let mut scoped = args.clone();
            scoped["intent"] = json!(intent);
            scoped["path"] = json!("queue");
            let result = tool.execute(&ctx, scoped).await.unwrap();
            assert!(result.text.contains("Candidate queue/worker.ts:2:17"));
        }
        std::fs::write(root.join("queue/worker.ts"), format!("\n{source}")).unwrap();
        let result = tool.execute(&ctx, args).await.unwrap();
        assert!(result.text.contains("Candidate queue/worker.ts:3:17"));
        let ignored = tool
            .execute(
                &ctx,
                json!({"query": "Where is pending work kept until the timer fires?",
            "include": "ignored.ts"}),
            )
            .await
            .unwrap();
        assert!(ignored.text.starts_with("No code candidates matched"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn explore_labels_text_fallback_without_lsp() {
        let (ctx, root, _owner) = context("explore-fallback");
        std::fs::write(
            root.join("source.ts"),
            "// 😀 old_name\nconst old_name = 1;\nconst old_name_backup = 2;\n",
        )
        .unwrap();
        let tool = ExploreContext(None);
        for args in [
            json!({"query": "old_name", "references": true}),
            json!({"query": "old_name", "path": "source.ts", "line": 1, "column": 6, "references": true}),
            json!({"query": "source::old_name", "path": "source.ts", "line": 1, "column": 6, "intent": "references"}),
        ] {
            let output = tool.execute(&ctx, args).await.unwrap().text;
            assert!(output.contains("unverified symbol bindings"));
            assert!(output.contains("const old_name = 1"));
            assert!(!output.contains("old_name_backup"));
        }
        let regex = tool
            .execute(&ctx, json!({"query": "old_name.*"}))
            .await
            .unwrap_err();
        assert!(
            regex
                .to_string()
                .contains("set mode for text and regular expressions")
        );
        let outline = tool
            .execute(&ctx, json!({"path": "source.ts"}))
            .await
            .unwrap();
        assert!(outline.text.contains("Outline of source.ts"));
        assert!(
            tool.execute(&ctx, json!({"path": "source.ts", "line": 1, "column": 500}))
                .await
                .is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn go_code_actions_apply_with_the_same_filter_and_keep_file_tools_available() {
        let Some(lsp) = fake_lsp(Language::Go) else {
            return;
        };
        let (ctx, root, _owner) = context("go-code-action");
        let file = root.join("main.go");
        let source = "package example\n\nfunc value() int { return 1 }\n";
        std::fs::write(root.join("go.mod"), "module example\n").unwrap();
        std::fs::write(&file, source).unwrap();
        let registry = ToolRegistry::new_with_lsp(Some(lsp));

        let schemas = registry.schemas();
        for name in [
            "code_action",
            "explore_context",
            "apply_patch",
            "run_command",
        ] {
            assert!(
                schemas
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|schema| { schema["function"]["name"] == name })
            );
        }

        let mut args = json!({
            "path": "main.go",
            "line": 3, "column": 20,
            "end_line": 3, "end_column": 28,
            "kind": "refactor.rewrite"
        });
        let listed = registry
            .execute(&ctx, &Allow, "code_action", "list", args.clone())
            .await;
        assert!(listed.ok, "{}", listed.output);
        assert!(listed.output.contains("Insert marker"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source);

        args["title"] = json!("Insert marker");
        let applied = registry
            .execute(&ctx, &Allow, "code_action", "apply", args)
            .await;
        assert!(applied.ok, "{}", applied.output);
        assert_eq!(applied.diffs[0].path, "main.go");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            format!("// marker\n{source}")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
