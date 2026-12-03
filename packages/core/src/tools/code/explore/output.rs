use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use crate::lsp::{Location, Symbol, documents};
use crate::paths::relative_text;
use crate::tools::{ToolContext, ToolError};

const PREVIEW_FILES: usize = 4;
const PREVIEW_LINES_PER_FILE: usize = 2;
const PREVIEW_CHARS: usize = 160;

pub(super) async fn render_locations(
    ctx: &ToolContext,
    mut locations: Vec<Location>,
    limit: usize,
    references: bool,
) -> Result<String, ToolError> {
    locations.sort_unstable();
    locations.dedup();
    let label = if references {
        "references"
    } else {
        "definitions"
    };
    if locations.is_empty() {
        return Ok(format!(
            "LSP {label}: none reported. Results may be incomplete while the server is indexing.\n"
        ));
    }

    let total = locations.len();
    let mut files: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for location in &locations {
        files
            .entry((location.external, &location.path))
            .or_default()
            .push(location);
    }
    let shown = limit.min(total);
    let mut remaining = shown;
    let mut counts = vec![0; files.len().min(shown)];
    while remaining > 0 {
        for (count, items) in counts.iter_mut().zip(files.values()) {
            if *count == items.len() {
                continue;
            }
            *count += 1;
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    }

    let mut output = format!("LSP {label}: {total} in {} file(s).\n", files.len());
    for (index, (((external, path), items), count)) in files.iter().zip(&counts).enumerate() {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let path_label = relative_text(&ctx.workspace.relative(path));
        let _ = writeln!(output, "{path_label} ({}):", items.len());
        let source = if index < PREVIEW_FILES && !external {
            documents::read(ctx.workspace.root(), path).await.ok()
        } else {
            None
        };
        for (index, hit) in items.iter().take(*count).enumerate() {
            let _ = write!(output, "  {}:{}", hit.line, hit.column);
            if hit.external {
                output.push_str(" (external; server columns)");
            } else if index < PREVIEW_LINES_PER_FILE
                && let Some(line) = source
                    .as_deref()
                    .and_then(|text| text.lines().nth(hit.line.saturating_sub(1) as usize))
            {
                let offset =
                    (hit.column.saturating_sub(1) as usize).saturating_sub(PREVIEW_CHARS / 2);
                let mut chars = line.chars().skip(offset);
                let excerpt: String = chars.by_ref().take(PREVIEW_CHARS).collect();
                let _ = write!(
                    output,
                    " | {}{}{}",
                    if offset > 0 { "…" } else { "" },
                    excerpt.trim_end(),
                    if chars.next().is_some() { "…" } else { "" }
                );
            }
            output.push('\n');
        }
        if *count < items.len() {
            let _ = writeln!(output, "  … {} more in this file.", items.len() - count);
        }
    }
    if shown < total {
        let _ = writeln!(
            output,
            "Showing {shown} of {total} across {} of {} file(s).",
            counts.len(),
            files.len()
        );
    }
    Ok(output)
}

pub(super) fn render_symbols(
    output: &mut String,
    symbols: &[Symbol],
    workspace: &Path,
    depth: usize,
    remaining: &mut usize,
) -> bool {
    for symbol in symbols {
        if *remaining == 0 {
            return true;
        }
        *remaining -= 1;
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
        if render_symbols(output, &symbol.children, workspace, depth + 1, remaining) {
            return true;
        }
    }
    false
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
