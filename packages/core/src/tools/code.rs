//! Semantic code tools backed by a language server.
//!
//! Reads answer "where is this symbol bound"; writes hand the edit to the
//! server and apply the returned `WorkspaceEdit` through the file tools'
//! diff and atomic-write path.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::tool::parse_args;
use super::{Tool, ToolAccess, ToolContext, ToolError, ToolOutput, ToolRegistry};
use crate::lsp::{Data, Lsp, LspError, Query, QueryResult, Symbol};

pub(crate) fn register(registry: &mut ToolRegistry, lsp: Arc<Lsp>) {
    if !lsp.available() {
        return;
    }
    for name in [
        "code_symbols",
        "code_definition",
        "code_references",
        "code_rename",
        "code_action",
    ] {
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
    new_name: Option<String>,
    kind: Option<String>,
    title: Option<String>,
    limit: Option<usize>,
}

impl Tool for CodeTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &'static str {
        match self.name {
            "code_symbols" => {
                "List a file's symbols with the exact declaration positions the other code tools take. Use it when grep found a name but you do not know which declaration applies, or to get the position for code_references and code_rename. Positions are 1-based lines and 1-based Unicode character columns."
            }
            "code_definition" => {
                "Resolve a name to its declaration through the language server. Use it when imports, re-exports, traits or shadowing make a text match ambiguous; external declarations are reported without reading them."
            }
            "code_references" => {
                "List only the references bound to the symbol at this declaration. Call it before renaming a name that may also exist in another type, crate or import. Results can be incomplete while the server is still indexing; a missing reference is not proof of absence."
            }
            "code_rename" => {
                "Rename a symbol across the workspace through the language server. This updates imports, re-exports and aliases that text search misses, and refuses names the compiler would reject. Prefer it over editing references by hand; verify with the project's build or tests afterwards."
            }
            _ => {
                "List or apply language-server code actions at a position: extract function, inline, add import, quick fixes and other refactors the server implements. Without title it lists actions; with title it applies exactly that action and returns the edited files."
            }
        }
    }

    fn parameters(&self) -> Value {
        let mut properties = json!({
            "path": {"type": "string", "minLength": 1, "description": "Source file, relative to the workspace."}
        });
        let mut required = vec!["path"];
        if self.name != "code_symbols" {
            properties["line"] = json!({
                "type": "integer", "minimum": 1,
                "description": "1-based line of the symbol, as returned by code_symbols or code_references."
            });
            properties["column"] = json!({
                "type": "integer", "minimum": 1,
                "description": "1-based Unicode character column of the symbol."
            });
            required.push("line");
            required.push("column");
        }
        match self.name {
            "code_definition" | "code_references" => {
                properties["limit"] = json!({
                    "type": "integer", "minimum": 1, "maximum": 500, "default": 100,
                    "description": "Maximum entries to print."
                });
            }
            "code_rename" => {
                properties["new_name"] = json!({
                    "type": "string", "minLength": 1, "maxLength": 256,
                    "description": "New symbol name."
                });
                required.push("new_name");
            }
            "code_action" => {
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
                    "description": "Optional action kind filter, such as refactor.extract or quickfix."
                });
                properties["title"] = json!({
                    "type": "string",
                    "description": "Exact title to apply. Omit to list the actions available at this position."
                });
            }
            _ => {}
        }
        json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
    }

    fn guidance(&self) -> &'static str {
        match self.name {
            "code_symbols" | "code_definition" | "code_references" => {
                "Code tool positions are 1-based lines and 1-based Unicode character columns. Prefer code_references over grep before a rename, then use code_rename instead of editing each reference."
            }
            _ => {
                "After code_rename or code_action, inspect the diff and run the project's build or tests (for example cargo check) to verify the semantic edit."
            }
        }
    }

    fn summary(&self, args: &Value) -> String {
        let path = args["path"].as_str().unwrap_or_default();
        match (args["line"].as_u64(), args["column"].as_u64()) {
            (Some(line), Some(column)) => format!("{path}:{line}:{column}"),
            _ => path.into(),
        }
    }

    fn access(&self) -> ToolAccess {
        match self.name {
            "code_symbols" | "code_definition" | "code_references" => ToolAccess::ReadOnly,
            _ => ToolAccess::Execute,
        }
    }

    fn is_concurrency_safe(&self) -> bool {
        self.access() == ToolAccess::ReadOnly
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
            "code_symbols" => {
                let result = self
                    .lsp
                    .query(&ctx.workspace, &path, Query::Symbols, 500, &ctx.cancel)
                    .await
                    .map_err(failure)?;
                Ok(ToolOutput::text(
                    self.render_symbols(ctx.workspace.root(), result),
                ))
            }
            "code_definition" | "code_references" => {
                let (line, column) = position(&args)?;
                let query = if self.name == "code_definition" {
                    Query::Definition { line, column }
                } else {
                    Query::References { line, column }
                };
                let limit = args.limit.unwrap_or(100).clamp(1, 500);
                let result = self
                    .lsp
                    .query(&ctx.workspace, &path, query, limit, &ctx.cancel)
                    .await
                    .map_err(failure)?;
                Ok(ToolOutput::text(self.render_locations(
                    ctx.workspace.root(),
                    result,
                    limit,
                )))
            }
            "code_rename" => {
                let (line, column) = position(&args)?;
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
                    .rename(&ctx.workspace, &path, line, column, new_name, &ctx.cancel)
                    .await
                    .map_err(failure)?;
                let mut output = format!(
                    "Renamed to {new_name}: {} edit(s) across {} file(s).",
                    applied.edits,
                    applied.paths.len()
                );
                if applied.edits == 0 {
                    output =
                        "The language server returned no edits; the symbol was left unchanged."
                            .into();
                }
                output.push_str(
                    "\nInspect the diff, then run the project's build or tests (for example cargo check).",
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
                            .actions(&ctx.workspace, &path, range, args.kind, &ctx.cancel)
                            .await
                            .map_err(failure)?;
                        Ok(ToolOutput::text(render_actions(
                            &args.path, line, column, &actions,
                        )))
                    }
                    Some(title) => {
                        let applied = self
                            .lsp
                            .apply_action(&ctx.workspace, &path, range, title, &ctx.cancel)
                            .await
                            .map_err(failure)?;
                        let mut output = format!(
                            "Applied {title:?}: {} edit(s) across {} file(s).",
                            applied.edits,
                            applied.paths.len()
                        );
                        output.push_str(
                            "\nInspect the diff, then run the project's build or tests (for example cargo check).",
                        );
                        Ok(ToolOutput::with_diffs(output, applied.diffs))
                    }
                }
            }
        }
    }

    fn render_symbols(&self, workspace: &Path, result: QueryResult) -> String {
        let Data::Symbols(symbols) = result.data else {
            return "No symbols returned.".into();
        };
        if symbols.is_empty() {
            return "No symbols were returned for this file.".into();
        }
        let mut output = String::new();
        render_symbols(&mut output, &symbols, workspace, 0);
        if result.truncated {
            output.push_str("… more symbols not shown.\n");
        }
        output
    }

    fn render_locations(&self, workspace: &Path, result: QueryResult, limit: usize) -> String {
        let Data::Locations(locations) = result.data else {
            return "No locations returned.".into();
        };
        if locations.is_empty() {
            return format!(
                "No {} found. The server may still be indexing; check with the declaration first.",
                if self.name == "code_definition" {
                    "definition"
                } else {
                    "references"
                }
            );
        }
        let mut output = String::new();
        for location in locations.iter().take(limit) {
            let path = crate::paths::strip_workspace(workspace, &location.path)
                .unwrap_or_else(|| location.path.clone());
            let suffix = if location.external {
                " (external; UTF-16 columns)"
            } else {
                ""
            };
            let _ = writeln!(
                output,
                "{}:{}:{}{}",
                path.display(),
                location.line,
                location.column,
                suffix
            );
        }
        if locations.len() > limit {
            let _ = writeln!(output, "… {} more not shown.", locations.len() - limit);
        }
        output
    }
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

fn render_symbols(output: &mut String, symbols: &[Symbol], workspace: &Path, depth: usize) {
    for symbol in symbols {
        let path = crate::paths::strip_workspace(workspace, &symbol.location.path)
            .unwrap_or_else(|| symbol.location.path.clone());
        let _ = writeln!(
            output,
            "{:indent$}{} [{}] {}:{}:{}",
            "",
            symbol.name,
            kind_name(symbol.kind),
            path.display(),
            symbol.location.line,
            symbol.location.column,
            indent = depth * 2
        );
        render_symbols(output, &symbol.children, workspace, depth + 1);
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
        let mut details = Vec::new();
        if let Some(kind) = &action.kind {
            details.push(kind.clone());
        }
        if action.preferred {
            details.push("preferred".into());
        }
        if details.is_empty() {
            let _ = writeln!(output, "- {}", action.title);
        } else {
            let _ = writeln!(output, "- {} ({})", action.title, details.join(", "));
        }
    }
    output.push_str("Call code_action again with the exact title to apply one.\n");
    output
}

fn kind_name(kind: u32) -> &'static str {
    match kind {
        2 => "module",
        5 => "class",
        6 => "method",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "trait",
        12 => "function",
        13 => "variable",
        14 => "constant",
        22 => "enum member",
        23 => "struct",
        24 => "event",
        _ => "symbol",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::lsp::{Language, ServerCommand};
    use crate::tools::test_support::context;

    fn fixture(
        tag: &str,
    ) -> Option<(
        Arc<Lsp>,
        crate::tools::ToolContext,
        PathBuf,
        crate::tools::CancelHandle,
    )> {
        let python = crate::lsp::server::find_program("python3")?;
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/lsp/fake_server.py");
        let lsp = Arc::new(Lsp::with_commands(HashMap::from([(
            Language::Rust,
            ServerCommand {
                program: python,
                args: vec![script.to_string_lossy().into_owned()],
            },
        )])));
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
    async fn rename_tool_reports_edits_and_diffs() {
        let Some((lsp, ctx, root, _owner)) = fixture("code-rename-tool") else {
            return;
        };
        let tool = CodeTool {
            name: "code_rename",
            lsp,
        };
        let output = tool
            .execute(
                &ctx,
                json!({"path": "src/lib.rs", "line": 1, "column": 4, "new_name": "new_name"}),
            )
            .await
            .unwrap();
        assert!(output.text.contains("2 edit(s)"), "{}", output.text);
        assert_eq!(output.diffs.len(), 1);
        assert_eq!(
            std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "fn new_name() {}\nfn caller() { new_name(); }\n"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn symbol_and_action_tools_render_model_positions() {
        let Some((lsp, ctx, root, _owner)) = fixture("code-symbol-tool") else {
            return;
        };
        let symbols = CodeTool {
            name: "code_symbols",
            lsp: lsp.clone(),
        };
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
        assert!(listed.text.contains("Insert marker"), "{}", listed.text);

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
}
