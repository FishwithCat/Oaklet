use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::failure;
use crate::lsp::{Data, Language, Lsp, LspError, Query, QueryResult, Symbol, documents};
use crate::paths::relative_text;
use crate::tools::outline::FileOutline;
use crate::tools::search::{self, GrepArgs, GrepMode};
use crate::tools::{Tool, ToolAccess, ToolContext, ToolError, ToolOutput, parse_args};

const LSP_BUDGET: Duration = Duration::from_secs(60);
const ANCHOR_LIMIT: usize = 8;
static IDENTIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{XID_Start}_$][\p{XID_Continue}$]*").unwrap());

pub(in crate::tools) struct ExploreContext(pub Option<Arc<Lsp>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    query: Option<String>,
    path: Option<String>,
    include: Option<String>,
    mode: Option<GrepMode>,
    line: Option<u32>,
    column: Option<u32>,
    #[serde(default)]
    references: bool,
    limit: Option<usize>,
}

impl Tool for ExploreContext {
    fn name(&self) -> &str {
        "explore_context"
    }

    fn description(&self) -> &'static str {
        "Explore workspace code. Pass an exact identifier as query to locate a definition with LSP, a source path alone to list its symbols, or path with line and column to resolve a specific usage. Set references=true with a position to find bound usages. For error strings and regular expressions, pass query with mode=content, files, or count. When semantic lookup is unavailable, results identify the source-based fallback."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "minLength": 1, "description": "Exact symbol name or a Rust regular expression. Omit when supplying a source position or listing a file's symbols."},
                "path": {"type": "string", "description": "Workspace file or directory to search. Use a file for positions and symbol lists."},
                "include": {"type": "string", "description": "Optional glob to filter query candidates, such as *.rs or *.{ts,tsx}."},
                "mode": {"type": "string", "enum": ["content", "files", "count"], "description": "Explicit text search. Return matching lines, unique files, or match counts per file. Omit for automatic symbol navigation."},
                "line": {"type": "integer", "minimum": 1, "description": "1-based symbol line."},
                "column": {"type": "integer", "minimum": 1, "description": "1-based Unicode character column."},
                "references": {"type": "boolean", "description": "Find bound references instead of the definition. Requires path, line and column."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum semantic locations to return, default 100."}
            },
            "additionalProperties": false
        })
    }

    fn guidance(&self) -> &'static str {
        "Start code discovery with explore_context and an exact identifier, or pass a known path, line and column to resolve imports and ambiguous names. Set references=true at a known position to inspect impact. Use explicit text mode for error strings and regex patterns. Prefer explore_context over running shell grep or rg."
    }

    fn summary(&self, args: &Value) -> String {
        if let Some(query) = args["query"].as_str() {
            return query.into();
        }
        let path = args["path"].as_str().unwrap_or_default();
        match (args["line"].as_u64(), args["column"].as_u64()) {
            (Some(line), Some(column)) => format!("{path}:{line}:{column}"),
            _ => path.into(),
        }
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::ReadOnly
    }

    fn is_concurrency_safe(&self) -> bool {
        true
    }

    fn timeout(&self) -> Option<Duration> {
        Some(LSP_BUDGET + search::SEARCH_TIMEOUT * 2 + Duration::from_secs(5))
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { self.run(ctx, parse_args(args)?).await.map(ToolOutput::text) })
    }
}

impl ExploreContext {
    async fn run(&self, ctx: &ToolContext, args: Args) -> Result<String, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let limit = args.limit.unwrap_or(100).clamp(1, 500);
        if let Some(pattern) = args.query {
            if pattern.is_empty() || args.line.is_some() || args.column.is_some() || args.references
            {
                return Err(ToolError::InvalidArguments(
                    "Supply a non-empty query without a source position or references.".into(),
                ));
            }
            let is_symbol = args.mode.is_none()
                && IDENTIFIER
                    .find(&pattern)
                    .is_some_and(|m| m.as_str() == pattern);
            let grep = GrepArgs {
                pattern,
                path: args.path,
                include: args.include,
                mode: args.mode.unwrap_or_default(),
                whole_identifier: is_symbol,
            };
            if is_symbol {
                return self.symbol(ctx, grep, limit).await;
            }
            return search::grep(ctx, grep).await;
        }
        if args.mode.is_some() || args.include.is_some() {
            return Err(ToolError::InvalidArguments(
                "mode and include require a query.".into(),
            ));
        }
        let path = args.path.ok_or_else(|| {
            ToolError::InvalidArguments("Supply a query or source file path.".into())
        })?;
        let file = ctx.workspace.resolve(&path)?;
        if !file.is_file() {
            return Err(ToolError::Failed(format!("Not a file: {path}")));
        }
        let (query, position) =
            match (args.line, args.column) {
                (Some(line), Some(column)) if line > 0 && column > 0 => {
                    let query = if args.references {
                        Query::References { line, column }
                    } else {
                        Query::Definition { line, column }
                    };
                    (query, Some((line, column)))
                }
                (None, None) if !args.references => (Query::Symbols, None),
                _ => return Err(ToolError::InvalidArguments(
                    "Supply both line and column as positive, 1-based coordinates for navigation."
                        .into(),
                )),
            };

        let reason = match self.query(ctx, &file, query, limit).await {
            Ok(result) => match result.data {
                Data::Symbols(ref symbols) if !symbols.is_empty() => {
                    let mut output = "LSP symbols:\n".to_owned();
                    render_symbols(&mut output, symbols, ctx.workspace.root(), 0);
                    return Ok(output);
                }
                Data::Locations(ref locations) if args.references || !locations.is_empty() => {
                    return Ok(render_locations(ctx, &result, limit, args.references));
                }
                _ => "The language server returned no results.".to_owned(),
            },
            Err(error @ (LspError::Cancelled | LspError::Invalid(_))) => {
                return Err(failure(error));
            }
            Err(error) => error.to_string(),
        };
        let Some((line, column)) = position else {
            let outline = FileOutline.execute(ctx, json!({"path": path})).await?;
            return Ok(format!("{reason}\n{}", outline.text));
        };

        let source = documents::read(ctx.workspace.root(), &file)
            .await
            .map_err(failure)?;
        let position = documents::from_model(&source, line, column, "utf-8").map_err(failure)?;
        let source_line = source
            .split('\n')
            .nth(position.line as usize)
            .unwrap_or_default();
        let offset = position.character as usize;
        let Some(symbol) = IDENTIFIER
            .find_iter(source_line)
            .find(|m| m.range().contains(&offset))
        else {
            return Err(ToolError::Failed(format!(
                "{reason} Select an identifier or search with query."
            )));
        };
        text_fallback(
            ctx,
            GrepArgs {
                pattern: symbol.as_str().into(),
                path: None,
                include: None,
                mode: GrepMode::Content,
                whole_identifier: true,
            },
            &reason,
        )
        .await
    }

    async fn query(
        &self,
        ctx: &ToolContext,
        file: &Path,
        query: Query,
        limit: usize,
    ) -> Result<QueryResult, LspError> {
        let lsp = self
            .0
            .as_ref()
            .ok_or_else(|| LspError::Unavailable("No language server is available.".into()))?;
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(LspError::Cancelled),
            result = tokio::time::timeout(LSP_BUDGET, lsp.query(&ctx.workspace, file, query, limit, &ctx.cancel)) => {
                result.unwrap_or(Err(LspError::Timeout))
            }
        }
    }

    async fn symbol(
        &self,
        ctx: &ToolContext,
        grep: GrepArgs,
        limit: usize,
    ) -> Result<String, ToolError> {
        let languages: Vec<_> = Language::ALL
            .into_iter()
            .filter(|language| {
                self.0
                    .as_ref()
                    .is_some_and(|lsp| lsp.available_for(*language))
            })
            .collect();
        if languages.is_empty() {
            return text_fallback(ctx, grep, "No language server is available.").await;
        }
        let scope = ctx.workspace.resolve(grep.path.as_deref().unwrap_or("."))?;
        let include = grep
            .include
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(search::compile_glob)
            .transpose()?;
        let workspace = ctx.workspace.clone();
        let cancel = ctx.cancel.clone();
        let symbol = grep.pattern.clone();
        let anchors = tokio::task::spawn_blocking(move || {
            let mut anchors = Vec::new();
            search::scan_text_files(
                &workspace,
                &cancel,
                &scope,
                |path| {
                    Language::for_path(path).is_some_and(|language| languages.contains(&language))
                        && include
                            .as_ref()
                            .is_none_or(|glob| search::matches(glob, path))
                },
                |path, source| {
                    // shortcut: try two positions per file, add workspace symbol lookup if common names exhaust the probes.
                    let positions = source.lines().enumerate().filter_map(|(line, text)| {
                        let hit = IDENTIFIER.find_iter(text).find(|m| m.as_str() == symbol)?;
                        Some((
                            workspace.root().join(path),
                            line as u32 + 1,
                            text[..hit.start()].chars().count() as u32 + 1,
                        ))
                    });
                    anchors.extend(positions.take(2.min(ANCHOR_LIMIT - anchors.len())));
                    anchors.len() < ANCHOR_LIMIT
                },
            )?;
            Ok::<_, ToolError>(anchors)
        })
        .await
        .map_err(|error| ToolError::Failed(format!("Symbol search task failed: {error}")))??;

        let mut reason = "No LSP definition was found in the searched scope.".to_owned();
        let resolution = tokio::time::timeout(LSP_BUDGET, async {
            for (file, line, column) in anchors {
                match self.query(ctx, &file, Query::Definition { line, column }, limit).await {
                    Ok(result) if matches!(&result.data, Data::Locations(items) if !items.is_empty()) => {
                        let anchor = ctx.workspace.relative(&file);
                        return Ok(Some(format!(
                            "Resolved from {}:{line}:{column}. For an ambiguous name, pass its usage position.\n{}",
                            relative_text(&anchor), render_locations(ctx, &result, limit, false),
                        )));
                    }
                    Ok(_) => {}
                    Err(LspError::Cancelled) => return Err(ToolError::Cancelled),
                    Err(error) => reason = error.to_string(),
                }
            }
            Ok(None)
        }).await;
        match resolution {
            Ok(Ok(Some(output))) => return Ok(output),
            Ok(Err(error)) => return Err(error),
            Ok(Ok(None)) => {}
            Err(_) => reason = LspError::Timeout.to_string(),
        }
        text_fallback(ctx, grep, &reason).await
    }
}

async fn text_fallback(
    ctx: &ToolContext,
    args: GrepArgs,
    reason: &str,
) -> Result<String, ToolError> {
    let label = format!("{:?}", args.pattern);
    let output = search::grep(ctx, args).await?;
    Ok(format!(
        "{reason}\nText matches for {label} (unverified symbol bindings):\n{output}"
    ))
}

fn render_locations(
    ctx: &ToolContext,
    result: &QueryResult,
    limit: usize,
    references: bool,
) -> String {
    let Data::Locations(locations) = &result.data else {
        return String::new();
    };
    let mut output = if references {
        "LSP references:\n"
    } else {
        "LSP definitions:\n"
    }
    .to_owned();
    if locations.is_empty() {
        output.push_str(
            "No references reported. Results may be incomplete while the server is indexing.\n",
        );
    }
    for location in locations.iter().take(limit) {
        let path = ctx.workspace.relative(&location.path);
        let suffix = if location.external {
            " (external; UTF-16 columns)"
        } else {
            ""
        };
        let _ = writeln!(
            output,
            "{}:{}:{}{}",
            relative_text(&path),
            location.line,
            location.column,
            suffix
        );
    }
    if result.truncated {
        let _ = writeln!(output, "… {} more not shown.", locations.len() - limit);
    }
    output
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
            relative_text(&path),
            symbol.location.line,
            symbol.location.column,
            indent = depth * 2
        );
        render_symbols(output, &symbol.children, workspace, depth + 1);
    }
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
