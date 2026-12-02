//! Semantic code tools backed by a language server.
//!
//! Reads answer "where is this symbol bound"; writes hand the edit to the
//! server and apply the returned `WorkspaceEdit` through the file tools'
//! diff and atomic-write path.

mod extract;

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
use crate::lsp::{Data, Lsp, LspError, Query, QueryResult, RenameTarget, Symbol};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RefactorFocus {
    ReadOrEdit(&'static str),
    RenameOrLocate,
    RetryRename,
    Edit(&'static str),
    Verify(&'static [&'static str]),
}

impl RefactorFocus {
    pub(crate) fn primary(self) -> &'static str {
        match self {
            Self::ReadOrEdit(tool) | Self::Edit(tool) => tool,
            Self::RenameOrLocate | Self::RetryRename => "code_rename",
            Self::Verify(_) => "run_command",
        }
    }

    pub(crate) fn allows(self, name: &str) -> bool {
        name == self.primary()
            || matches!(self, Self::ReadOrEdit(_)) && name == "read_file"
            || matches!(self, Self::ReadOrEdit("code_rename") | Self::RenameOrLocate)
                && name == "code_symbols"
    }

    pub(crate) fn guidance(self) -> String {
        match self {
            Self::ReadOrEdit("code_rename") | Self::RenameOrLocate => {
                "Use code_rename with the declaration path, symbol, and new name. If you need to distinguish declarations, use code_symbols on that file and pass the intended position to code_rename.".into()
            }
            Self::ReadOrEdit(tool) => format!(
                "For this request, start with {tool}. If you need the declaration or source selection, use read_file on the named file."
            ),
            Self::RetryRename => "The previous turn requested unavailable tools. Use code_rename with the declaration already located.".into(),
            Self::Edit(tool) => format!("Use {tool} for the requested semantic edit on this turn."),
            Self::Verify(args) => format!(
                "The semantic edit was applied. Run cargo {} in the foreground.",
                args.join(" ")
            ),
        }
    }
}

pub(crate) fn register(registry: &mut ToolRegistry, lsp: Arc<Lsp>) {
    register_matching(registry, lsp, |_| true);
}

pub(crate) fn register_matching(
    registry: &mut ToolRegistry,
    lsp: Arc<Lsp>,
    include: impl Fn(&str) -> bool,
) {
    if !lsp.available() {
        return;
    }
    let extract = extract::ExtractFunction;
    if include(extract.name()) {
        registry.push(Box::new(extract));
    }
    for name in [
        "code_symbols",
        "code_definition",
        "code_references",
        "code_rename",
        "code_action",
    ] {
        if include(name) {
            registry.push(Box::new(CodeTool {
                name,
                lsp: lsp.clone(),
            }));
        }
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
    limit: Option<usize>,
}

impl Tool for CodeTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &'static str {
        match self.name {
            "code_symbols" => {
                "List a file's symbols and declaration positions. Use this when you know the file and need the position for a semantic edit. Positions are 1-based lines and 1-based Unicode character columns."
            }
            "code_definition" => {
                "Resolve a name to its declaration through the language server. Use it when imports, re-exports, traits or shadowing make a text match ambiguous; external declarations are reported without reading them."
            }
            "code_references" => {
                "Inspect the usages bound to a symbol when you need to report its impact or understand how it is used. Results can be incomplete while the server is indexing."
            }
            "code_rename" => {
                "Rename a symbol and its bound references across the workspace. Pass the declaration file and new_name with either its symbol name or its line and column. Supply both the symbol and its position to check the name and disambiguate repeated declarations."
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
            if self.name != "code_rename" {
                required.push("line");
                required.push("column");
            }
        }
        match self.name {
            "code_definition" | "code_references" => {
                properties["limit"] = json!({
                    "type": "integer", "minimum": 1, "maximum": 500, "default": 100,
                    "description": "Maximum entries to print."
                });
            }
            "code_rename" => {
                properties["symbol"] = json!({
                    "type": "string", "minLength": 1,
                    "description": "Exact current declaration name. Optional when line and column are supplied. If supplied with a position, that position must start on this name."
                });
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
            "code_rename" => {
                "For a workspace-wide rename with a known declaration file and symbol name, call code_rename with path, symbol, and new_name first. The tool locates the declaration and updates its bound references. If the name is ambiguous, use code_symbols and retry at the intended position. Verify with one focused check."
            }
            "code_action" => {
                "To inline a Rust function everywhere, apply 'Inline into all callers' at the function declaration. If unavailable, list refactor.inline actions there. Use a call-site action for a single caller. After a successful inline, keep generated temporary bindings unless the task requires changing them and verify with one focused check. For other extractions, list code actions on the source selection."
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
        let _ = write!(output, "- title = {:?}", action.title);
        if let Some(kind) = &action.kind {
            let _ = write!(output, " | kind = {kind}");
        }
        if action.preferred {
            output.push_str(" | preferred");
        }
        output.push('\n');
    }
    output.push_str("To apply an action, pass its title value to code_action.\n");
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
}
