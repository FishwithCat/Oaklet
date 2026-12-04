mod bindings;
mod candidates;
mod output;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use self::output::{render_locations, render_symbols};
use super::failure;
use crate::lsp::{Data, Language, Location, Lsp, LspError, Query, QueryResult, Symbol, documents};
use crate::tools::outline::FileOutline;
use crate::tools::search::{self, GrepArgs, GrepMode};
use crate::tools::{Tool, ToolAccess, ToolContext, ToolError, ToolOutput, parse_args};

const LSP_BUDGET: Duration = Duration::from_secs(60);
// shortcut: bound file and position probes until workspace symbol search is available.
const SYMBOL_FILE_LIMIT: usize = 8;
const ANCHORS_PER_FILE: usize = 2;
const DEFAULT_LOCATIONS: usize = 12;
static IDENTIFIER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{XID_Start}_$][\p{XID_Continue}$]*").unwrap());

pub(in crate::tools) struct ExploreContext(pub Option<Arc<Lsp>>);

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Intent {
    Candidates,
    Definitions,
    References,
}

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
    intent: Option<Intent>,
    symbols: Option<Vec<String>>,
    limit: Option<usize>,
}

impl Tool for ExploreContext {
    fn name(&self) -> &str {
        "explore_context"
    }

    fn description(&self) -> &'static str {
        "Find code evidence from a behavior description or an exact symbol. Use intent=references to group known Rust definitions with their references. A file alone lists symbols. Set mode for regex searches."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "minLength": 1, "description": "Plain-language behavior to locate, an exact symbol for navigation, or a regex with mode."},
                "path": {"type": "string", "description": "File or directory scope. Use a file for line and column."},
                "include": {"type": "string", "description": "Filter candidate paths by glob (e.g. *.rs)."},
                "mode": {"type": "string", "enum": ["content", "files", "count"], "description": "Text results: ranked file cards with defining lines first, unique files, or counts per file. Omit for LSP."},
                "line": {"type": "integer", "minimum": 1, "description": "1-based symbol line."},
                "column": {"type": "integer", "minimum": 1, "description": "1-based Unicode character column."},
                "references": {"type": "boolean", "description": "Find bound references across the workspace by name or position."},
                "intent": {"type": "string", "enum": ["candidates", "definitions", "references"], "description": "Rank candidate code from behavior, or group Rust evidence by known symbol. Replaces mode, position, and references."},
                "symbols": {"type": "array", "minItems": 1, "maxItems": 4, "items": {"type": "string"}, "description": "Optional Rust symbol hints with definitions or references, for example [\"Printer::print\"]. Names in backticks or using :: also count as hints."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum preview locations. Behavior searches show 8 by default and cap at 12."}
            },
            "additionalProperties": false
        })
    }

    fn guidance(&self) -> &'static str {
        "Prefer explore_context over shell grep or rg. Describe the behavior using the vocabulary of the source, even when you have no symbol or path. For known Rust symbols, use intent=references to compare bindings or use a candidate's position to resolve one binding."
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
        let limit = args.limit.unwrap_or(DEFAULT_LOCATIONS).clamp(1, 500);
        let position = match (args.line, args.column) {
            (Some(line), Some(column)) if line > 0 && column > 0 => Some((line, column)),
            (None, None) => None,
            _ => {
                return Err(ToolError::InvalidArguments(
                    "Supply both line and column as positive, 1-based coordinates.".into(),
                ));
            }
        };

        if let Some(intent) = args.intent {
            if args.mode.is_some() || position.is_some() || args.references {
                return Err(ToolError::InvalidArguments(
                    "Use intent without mode, position, or references.".into(),
                ));
            }
            if matches!(intent, Intent::Candidates) {
                if args.symbols.is_some() {
                    return Err(ToolError::InvalidArguments(
                        "Use symbols with definitions or references.".into(),
                    ));
                }
                return candidates::search(ctx, args).await;
            }
            return self.bindings(ctx, args, intent).await;
        }
        if args.symbols.is_some() {
            return Err(ToolError::InvalidArguments(
                "Use symbols with intent.".into(),
            ));
        }

        if let Some(mode) = args.mode {
            if position.is_some() || args.references {
                return Err(ToolError::InvalidArguments(
                    "Text mode accepts a query without a position or references.".into(),
                ));
            }
            let pattern = args
                .query
                .ok_or_else(|| ToolError::InvalidArguments("Text mode requires a query.".into()))?;
            return search::grep(
                ctx,
                GrepArgs {
                    pattern,
                    path: args.path,
                    include: args.include,
                    mode,
                    whole_identifier: false,
                    limit: args.limit,
                },
            )
            .await;
        }

        if let Some(name) = &args.query {
            if !IDENTIFIER.find(name).is_some_and(|m| m.as_str() == name) {
                if position.is_none()
                    && !args.references
                    && name.split_whitespace().nth(1).is_some()
                {
                    return candidates::search(ctx, args).await;
                }
                return Err(ToolError::InvalidArguments(
                    "Supply an exact symbol name or set mode for text and regular expressions."
                        .into(),
                ));
            }
            if position.is_none() {
                return self
                    .symbol(
                        ctx,
                        GrepArgs {
                            pattern: name.clone(),
                            path: args.path,
                            include: args.include,
                            mode: GrepMode::Content,
                            whole_identifier: true,
                            limit: Some(limit),
                        },
                        args.references,
                        limit,
                    )
                    .await;
            }
        }
        if args.include.is_some() || (args.references && position.is_none()) {
            return Err(ToolError::InvalidArguments(
                "Use include with a search query. References require a symbol name or a position."
                    .into(),
            ));
        }
        let path = args.path.ok_or_else(|| {
            ToolError::InvalidArguments("Supply a query or source file path.".into())
        })?;
        let file = ctx.workspace.resolve(&path)?;
        if !file.is_file() {
            return Err(ToolError::Failed(format!("Not a file: {path}")));
        }

        let query = match position {
            Some((line, column)) => {
                if let Some(name) = &args.query {
                    let actual = identifier_at(ctx, &file, line, column).await?;
                    if actual.as_ref() != Some(name) {
                        return Err(ToolError::InvalidArguments(format!(
                            "Expected {name:?} at {path}:{line}:{column}. Check the name and position."
                        )));
                    }
                }
                if args.references {
                    Query::References { line, column }
                } else {
                    Query::Definition { line, column }
                }
            }
            None => Query::Symbols,
        };

        let reason = match self.query(ctx, &file, query, limit).await {
            Ok(result) => match result.data {
                Data::Symbols(ref symbols) if !symbols.is_empty() => {
                    let mut output = "LSP symbols:\n".to_owned();
                    let mut remaining = limit;
                    let omitted = render_symbols(
                        &mut output,
                        symbols,
                        ctx.workspace.root(),
                        0,
                        &mut remaining,
                    );
                    if result.truncated || omitted {
                        output.push_str(
                            "… more symbols omitted. Increase limit or search for a name.\n",
                        );
                    }
                    return Ok(output);
                }
                Data::Locations(locations) if args.references || !locations.is_empty() => {
                    return render_locations(ctx, locations, limit, args.references).await;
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

        let symbol = match args.query {
            Some(name) => Some(name),
            None => identifier_at(ctx, &file, line, column).await?,
        };
        let Some(symbol) = symbol else {
            return Err(ToolError::Failed(format!(
                "{reason} Select an identifier or search with query."
            )));
        };
        text_fallback(
            ctx,
            GrepArgs {
                pattern: symbol,
                path: None,
                include: None,
                mode: GrepMode::Content,
                whole_identifier: true,
                limit: Some(limit),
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
        references: bool,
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
        let scan = tokio::task::spawn_blocking(move || {
            let mut files = Vec::new();
            let stopped = search::scan_text_files(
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
                    let mut positions = source.lines().enumerate().flat_map(|(line, text)| {
                        let symbol = &symbol;
                        IDENTIFIER
                            .find_iter(text)
                            .filter(move |hit| hit.as_str() == symbol)
                            .map(move |hit| {
                                (
                                    line as u32 + 1,
                                    text[..hit.start()].chars().count() as u32 + 1,
                                )
                            })
                    });
                    let anchors: Vec<_> = positions.by_ref().take(ANCHORS_PER_FILE).collect();
                    if anchors.is_empty() {
                        return true;
                    }
                    if files.len() == SYMBOL_FILE_LIMIT {
                        return false;
                    }
                    files.push(SymbolFile {
                        path: workspace.root().join(path),
                        anchors,
                        more_anchors: positions.next().is_some(),
                    });
                    true
                },
            )?;
            Ok::<_, ToolError>((files, stopped))
        })
        .await
        .map_err(|error| ToolError::Failed(format!("Symbol search task failed: {error}")))?;
        let (files, mut incomplete) = match scan {
            Ok(scan) => scan,
            Err(ToolError::Timeout(_)) => {
                return text_fallback(
                    ctx,
                    grep,
                    "The semantic candidate scan reached its time limit.",
                )
                .await;
            }
            Err(error) => return Err(error),
        };

        let mut candidates = BTreeMap::new();
        let mut reason = "No LSP definition was found in the searched scope.".to_owned();
        let deadline = tokio::time::Instant::now() + LSP_BUDGET;
        let discovery = tokio::time::timeout_at(deadline, async {
            for file in files {
                if let Ok(QueryResult {
                    data: Data::Symbols(symbols),
                    ..
                }) = self.query(ctx, &file.path, Query::Symbols, limit).await
                {
                    let mut declarations = Vec::new();
                    collect_declarations(symbols, &grep.pattern, &file.path, &mut declarations);
                    if !declarations.is_empty() {
                        candidates.extend(declarations.into_iter().map(|location| {
                            let anchor = (location.path.clone(), location.line, location.column);
                            (location, anchor)
                        }));
                        continue;
                    }
                }
                incomplete |= file.more_anchors;
                for (line, column) in file.anchors {
                    match self
                        .query(ctx, &file.path, Query::Definition { line, column }, limit)
                        .await
                    {
                        Ok(QueryResult {
                            data: Data::Locations(locations),
                            ..
                        }) => {
                            for location in locations {
                                candidates
                                    .entry(location)
                                    .or_insert_with(|| (file.path.clone(), line, column));
                            }
                        }
                        Ok(_) => {}
                        Err(LspError::Cancelled) => return Err(ToolError::Cancelled),
                        Err(error) => {
                            incomplete = true;
                            reason = error.to_string();
                        }
                    }
                }
            }
            Ok::<_, ToolError>(())
        })
        .await;
        match discovery {
            Ok(result) => result?,
            Err(_) => {
                incomplete = true;
                reason = LspError::Timeout.to_string();
            }
        }

        if candidates.is_empty() {
            if incomplete {
                reason.push_str(" The semantic search was incomplete.");
            }
            return text_fallback(ctx, grep, &reason).await;
        }
        if references && candidates.len() == 1 && !incomplete {
            let (file, line, column) = candidates.values().next().unwrap();
            if identifier_at(ctx, file, *line, *column).await?.as_deref() != Some(&grep.pattern) {
                let result =
                    render_locations(ctx, candidates.into_keys().collect(), limit, false).await?;
                return Ok(format!(
                    "The reference position could not be verified. Pass the symbol's exact position.\n{result}"
                ));
            }
            let result = tokio::time::timeout_at(
                deadline,
                self.query(
                    ctx,
                    file,
                    Query::References {
                        line: *line,
                        column: *column,
                    },
                    limit,
                ),
            )
            .await
            .unwrap_or(Err(LspError::Timeout));
            if matches!(result, Err(LspError::Cancelled)) {
                return Err(ToolError::Cancelled);
            }
            let definitions =
                render_locations(ctx, candidates.into_keys().collect(), limit, false).await?;
            let references = match result {
                Ok(QueryResult {
                    data: Data::Locations(locations),
                    ..
                }) => render_locations(ctx, locations, limit, true).await?,
                Err(error) => text_fallback(ctx, grep, &error.to_string()).await?,
                Ok(_) => "The language server returned no reference locations.\n".into(),
            };
            return Ok(format!("{definitions}\n{references}"));
        }

        let mut output = String::new();
        if candidates.len() > 1 {
            output.push_str("Multiple definitions match. Pass the intended path, line and column to select a binding.\n");
        }
        if incomplete {
            output.push_str(
                "Semantic search was incomplete. Narrow the path or pass a source position.\n",
            );
        }
        output.push_str(
            &render_locations(ctx, candidates.into_keys().collect(), limit, false).await?,
        );
        Ok(output)
    }
}

struct SymbolFile {
    path: PathBuf,
    anchors: Vec<(u32, u32)>,
    more_anchors: bool,
}

fn collect_declarations(
    symbols: Vec<Symbol>,
    name: &str,
    path: &Path,
    locations: &mut Vec<Location>,
) {
    for symbol in symbols {
        let matches = symbol.name == name
            || (Language::for_path(path) == Some(Language::Swift)
                && symbol
                    .name
                    .split_once('(')
                    .is_some_and(|(base, _)| base == name));
        if matches && !symbol.location.external && symbol.location.path == path {
            locations.push(symbol.location);
        }
        collect_declarations(symbol.children, name, path, locations);
    }
}

async fn identifier_at(
    ctx: &ToolContext,
    file: &Path,
    line: u32,
    column: u32,
) -> Result<Option<String>, ToolError> {
    let source = documents::read(ctx.workspace.root(), file)
        .await
        .map_err(failure)?;
    let position = documents::from_model(&source, line, column, "utf-8").map_err(failure)?;
    let text = source
        .split('\n')
        .nth(position.line as usize)
        .unwrap_or_default();
    Ok(IDENTIFIER
        .find_iter(text)
        .find(|m| m.range().contains(&(position.character as usize)))
        .map(|m| m.as_str().to_owned()))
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
