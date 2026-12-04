use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use tree_sitter::{Point, Tree};

use super::{
    Args, ExploreContext, IDENTIFIER, Intent, LSP_BUDGET, candidates, identifier_at, search,
    text_fallback,
};
use crate::lsp::{Data, Location, LspError, Query, QueryResult, documents};
use crate::paths::relative_text;
use crate::syntax::{self, Grammar};
use crate::tools::{ToolContext, ToolError};

const MAX_DEFINITIONS: usize = 4;
const MAX_REFERENCES: usize = 3;
const OUTLINE_LIMIT: usize = 8192;
const LINE_CHARS: usize = 120;

static SYMBOL_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x) \x60 ([\p{XID_Start}_][\p{XID_Continue}_]*(?:::[\p{XID_Start}_][\p{XID_Continue}_]*)*) (?:\(\))? \x60
        | ([\p{XID_Start}_][\p{XID_Continue}_]*(?:::[\p{XID_Start}_][\p{XID_Continue}_]*)+)",
    )
    .unwrap()
});

struct Declaration {
    file: PathBuf,
    symbol: syntax::Symbol,
}

impl ExploreContext {
    pub(super) async fn bindings(
        &self,
        ctx: &ToolContext,
        mut args: Args,
        intent: Intent,
    ) -> Result<String, ToolError> {
        let names = symbol_hints(args.symbols.take(), args.query.as_deref())?;
        if names.is_empty() {
            return candidates::search(ctx, args).await;
        }
        let (declarations, incomplete) = find_declarations(ctx, &args, &names).await?;
        if declarations.is_empty() {
            let pattern = names
                .iter()
                .map(|name| regex::escape(leaf(name)))
                .collect::<Vec<_>>()
                .join("|");
            return text_fallback(
                ctx,
                search::GrepArgs {
                    pattern: format!(r"\b(?:{pattern})\b"),
                    path: args.path,
                    include: args.include,
                    mode: search::GrepMode::Content,
                    whole_identifier: false,
                    limit: Some(12),
                },
                "No matching Rust declarations were found within the search bounds.",
            )
            .await;
        }

        let mut output = String::new();
        let mut previews = BTreeMap::new();
        let deadline = tokio::time::Instant::now() + LSP_BUDGET;
        for Declaration { file, symbol } in declarations {
            let line = symbol.name_line;
            let column = symbol.name_column;
            let path = relative_text(&ctx.workspace.relative(&file));
            if identifier_at(ctx, &file, line, column).await?.as_deref() != Some(&symbol.name) {
                let _ = writeln!(
                    output,
                    "Declaration changed during lookup: {path}:{line}:{column}"
                );
                continue;
            }
            let name = if symbol.container.is_empty() {
                symbol.name
            } else {
                format!("{}::{}", symbol.container.replace(" / ", "::"), symbol.name)
            };
            let _ = writeln!(output, "Definition {path}:{line}:{column} — {name}");
            let declaration = Location {
                path: file,
                line,
                column,
                external: false,
            };
            render_source(ctx, &mut output, &mut previews, &declaration, false).await?;
            if matches!(intent, Intent::References) {
                self.render_references(ctx, &mut output, &mut previews, declaration, deadline)
                    .await?;
            }
        }
        if incomplete {
            output.push_str("Declaration search was incomplete. Narrow path or use more specific symbol hints.\n");
        }
        Ok(output)
    }

    async fn render_references(
        &self,
        ctx: &ToolContext,
        output: &mut String,
        previews: &mut BTreeMap<PathBuf, SourcePreview>,
        declaration: Location,
        deadline: tokio::time::Instant,
    ) -> Result<(), ToolError> {
        let Location {
            ref path,
            line,
            column,
            ..
        } = declaration;
        let result = tokio::time::timeout_at(
            deadline,
            self.query(
                ctx,
                path,
                Query::References { line, column },
                MAX_REFERENCES,
            ),
        )
        .await
        .unwrap_or(Err(LspError::Timeout));
        match result {
            Ok(QueryResult {
                data: Data::Locations(mut locations),
                ..
            }) => {
                locations.retain(|hit| hit != &declaration);
                locations.sort_unstable_by(|left, right| {
                    left.external
                        .cmp(&right.external)
                        .then_with(|| left.cmp(right))
                });
                locations.dedup();
                let _ = writeln!(output, "  Bound references: {}", locations.len());
                for hit in locations.iter().take(MAX_REFERENCES) {
                    render_source(ctx, output, previews, hit, true).await?;
                }
                if locations.len() > MAX_REFERENCES {
                    output.push_str(
                        "  … use this definition's position with references=true for more.\n",
                    );
                }
            }
            Err(LspError::Cancelled) => return Err(ToolError::Cancelled),
            Err(error) => {
                let _ = writeln!(output, "  Bound references unavailable: {error}");
            }
            Ok(_) => output.push_str("  Bound references unavailable.\n"),
        }
        Ok(())
    }
}

async fn find_declarations(
    ctx: &ToolContext,
    args: &Args,
    names: &[String],
) -> Result<(Vec<Declaration>, bool), ToolError> {
    let scope = ctx.workspace.resolve(args.path.as_deref().unwrap_or("."))?;
    let include = args
        .include
        .as_deref()
        .map(str::trim)
        .filter(|glob| !glob.is_empty())
        .map(search::compile_glob)
        .transpose()?;
    let workspace = ctx.workspace.clone();
    let cancel = ctx.cancel.clone();
    let names = names.to_vec();
    let limit = args
        .limit
        .unwrap_or(MAX_DEFINITIONS)
        .clamp(1, MAX_DEFINITIONS);
    tokio::task::spawn_blocking(move || {
        let mut declarations = Vec::new();
        let mut incomplete = false;
        let stopped = search::scan_text_files(
            &workspace,
            &cancel,
            &scope,
            |path| {
                Grammar::for_path(&path.to_string_lossy()) == Some(Grammar::Rust)
                    && include
                        .as_ref()
                        .is_none_or(|glob| search::matches(glob, path))
            },
            |path, source| {
                if !names.iter().any(|name| source.contains(leaf(name))) {
                    return true;
                }
                let Ok(outline) = syntax::outline(Grammar::Rust, source, OUTLINE_LIMIT, || {
                    cancel.is_cancelled()
                }) else {
                    incomplete = true;
                    return !cancel.is_cancelled();
                };
                incomplete |= outline.truncated || outline.has_errors;
                for symbol in outline.symbols {
                    if names.iter().any(|name| matches_hint(name, path, &symbol)) {
                        if declarations.len() == limit {
                            return false;
                        }
                        declarations.push(Declaration {
                            file: workspace.root().join(path),
                            symbol,
                        });
                    }
                }
                true
            },
        )?;
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        Ok((declarations, incomplete || stopped))
    })
    .await
    .map_err(|error| ToolError::Failed(format!("Declaration search task failed: {error}")))?
}

fn leaf(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

fn is_identifier(text: &str) -> bool {
    IDENTIFIER
        .find(text)
        .is_some_and(|hit| hit.as_str() == text)
}

fn symbol_hints(
    symbols: Option<Vec<String>>,
    query: Option<&str>,
) -> Result<Vec<String>, ToolError> {
    let explicit = symbols.is_some();
    let mut names = symbols.unwrap_or_else(|| {
        let query = query.unwrap_or_default().trim();
        if is_identifier(query) {
            return vec![query.to_owned()];
        }
        SYMBOL_HINT
            .captures_iter(query)
            .filter_map(|capture| capture.get(1).or_else(|| capture.get(2)))
            .map(|hit| hit.as_str().to_owned())
            .take(32)
            .collect()
    });
    names.sort_unstable();
    names.dedup();
    if (explicit && names.is_empty())
        || names.len() > MAX_DEFINITIONS
        || names
            .iter()
            .any(|name| name.len() > 256 || !name.split("::").all(is_identifier))
    {
        return Err(ToolError::InvalidArguments(
            "Supply up to four Rust symbol hints, such as Printer::print, or use mode for text search.".into(),
        ));
    }
    Ok(names)
}

fn matches_hint(name: &str, path: &Path, symbol: &syntax::Symbol) -> bool {
    if symbol.name != leaf(name) {
        return false;
    }
    let Some((scope, _)) = name.rsplit_once("::") else {
        return true;
    };
    let file = path.with_extension("");
    let parts: Vec<_> = file
        .iter()
        .filter_map(|part| part.to_str())
        .filter(|part| !matches!(*part, "src" | "lib" | "mod" | "main"))
        .chain(
            symbol
                .container
                .split(" / ")
                .filter(|part| !part.is_empty()),
        )
        .collect();
    parts.ends_with(&scope.split("::").collect::<Vec<_>>())
}

struct SourcePreview {
    text: String,
    tree: Option<Tree>,
}

impl SourcePreview {
    fn enclosing_function(&self, line: usize, column: u32) -> Option<(&str, usize)> {
        let tree = self.tree.as_ref()?;
        let position = documents::from_model(&self.text, line as u32, column, "utf-8").ok()?;
        let point = Point::new(line.checked_sub(1)?, position.character as usize);
        let mut node = tree
            .root_node()
            .named_descendant_for_point_range(point, point)?;
        loop {
            if node.kind() == "function_item" {
                let name = node.child_by_field_name("name")?;
                return Some((&self.text[name.byte_range()], node.start_position().row + 1));
            }
            node = node.parent()?;
        }
    }
}

async fn render_source(
    ctx: &ToolContext,
    output: &mut String,
    previews: &mut BTreeMap<PathBuf, SourcePreview>,
    location: &Location,
    reference: bool,
) -> Result<(), ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let line = location.line as usize;
    if location.external {
        let path = relative_text(&ctx.workspace.relative(&location.path));
        let _ = writeln!(
            output,
            "  Reference {path}:{line}:{} (external; server columns)",
            location.column
        );
        return Ok(());
    }
    if !previews.contains_key(&location.path)
        && let Ok(text) = documents::read(ctx.workspace.root(), &location.path).await
    {
        let cancel = ctx.cancel.clone();
        let preview = tokio::task::spawn_blocking(move || {
            let tree = Grammar::Rust.parse(&text, || cancel.is_cancelled()).ok();
            SourcePreview { text, tree }
        })
        .await
        .map_err(|error| ToolError::Failed(format!("Source preview task failed: {error}")))?;
        previews.insert(location.path.clone(), preview);
    }
    let preview = previews.get(&location.path);
    if reference {
        let path = relative_text(&ctx.workspace.relative(&location.path));
        let _ = write!(output, "  Reference {path}:{line}:{}", location.column);
        if let Some((name, start)) =
            preview.and_then(|source| source.enclosing_function(line, location.column))
        {
            let _ = write!(output, " in fn {name} (line {start})");
        }
        output.push('\n');
    }
    if let Some(preview) = preview {
        for (index, text) in preview
            .text
            .lines()
            .enumerate()
            .skip(line.saturating_sub(2))
            .take(3)
        {
            let offset = if index + 1 == line {
                (location.column as usize).saturating_sub(LINE_CHARS / 2)
            } else {
                0
            };
            let mut chars = text.chars().skip(offset);
            let excerpt: String = chars.by_ref().take(LINE_CHARS).collect();
            let marker = if index + 1 == line { ">" } else { " " };
            let _ = writeln!(
                output,
                "    {marker} {} | {}{}{}",
                index + 1,
                if offset > 0 { "…" } else { "" },
                excerpt.trim_end(),
                if chars.next().is_some() { "…" } else { "" },
            );
        }
    }
    Ok(())
}
