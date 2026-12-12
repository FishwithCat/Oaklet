//! The `apply_patch` tool adapter: arguments, previews, and the entry point.

use std::collections::HashSet;
use std::path::Path;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::commit::commit;
use super::parse::{PatchOperation, parse_patch};
use super::plan::{ResolvedPatch, plan, preflight};
use crate::tools::diff::{FileDiff, compute_diffs};
use crate::tools::{Tool, ToolContext, ToolError, ToolOutput, parse_args};

pub struct ApplyPatch;

/// Call-time preview of the requested operations, without touching disk.
fn preview_diffs(operations: &[PatchOperation]) -> Vec<FileDiff> {
    let mut diffs = Vec::new();
    for operation in operations {
        match operation {
            PatchOperation::Add { path, content, .. } => diffs.push(FileDiff {
                path: path.clone(),
                old_text: None,
                new_text: content.clone(),
            }),
            PatchOperation::Delete { .. } => {}
            PatchOperation::Update { path, hunks, .. } => {
                let old = hunks
                    .iter()
                    .flat_map(|hunk| hunk.old.iter().cloned())
                    .collect::<Vec<_>>();
                let new = hunks
                    .iter()
                    .flat_map(|hunk| hunk.new.iter().cloned())
                    .collect::<Vec<_>>();
                if !old.is_empty() || !new.is_empty() {
                    diffs.push(FileDiff {
                        path: path.clone(),
                        old_text: (!old.is_empty()).then(|| old.join("\n")),
                        new_text: new.join("\n"),
                    });
                }
            }
        }
    }
    diffs
}

/// Capture each path once, in first-touch order, including both move endpoints.
fn snapshots(plan: &[ResolvedPatch]) -> Vec<(&Path, &str, Option<String>)> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for op in plan {
        for (path, label) in std::iter::once((&op.source, &op.source_display))
            .chain(op.destination.iter().map(|(path, label)| (path, label)))
        {
            if seen.insert(path) {
                files.push((
                    path.as_path(),
                    label.as_str(),
                    std::fs::read_to_string(path).ok(),
                ));
            }
        }
    }
    files
}

impl Tool for ApplyPatch {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn description(&self) -> &'static str {
        "Apply one patch across UTF-8 files or separated hunks."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "input": {
                    "type": "string",
                    "description": "Enclose in *** Begin Patch and *** End Patch. Headers: *** Add File: path (+ lines), *** Update File: path (optional *** Move to: path), *** Delete File: path. Update hunks use @@ or @@ context, then space, +, or - prefixed lines. *** End of File anchors the final hunk. Use workspace-relative paths."
                }
            },
            "required": ["input"],
            "additionalProperties": false
        })
    }

    fn guidance(&self) -> &'static str {
        "Batch determined edits for one checkable change in apply_patch. Use unique hunk context. Validation precedes writes. Completed operations survive later failures. Re-read affected files before retrying."
    }

    fn summary(&self, args: &Value) -> String {
        let Some(input) = args.get("input").and_then(Value::as_str) else {
            return String::new();
        };
        let Ok(operations) = parse_patch(input) else {
            return String::new();
        };
        operations
            .iter()
            .take(3)
            .map(PatchOperation::path)
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn preview(&self, _ctx: &ToolContext, args: &Value) -> Vec<FileDiff> {
        let Some(input) = args.get("input").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Ok(operations) = parse_patch(input) else {
            return Vec::new();
        };
        preview_diffs(&operations)
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { apply_patch(ctx, args) })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyPatchArgs {
    input: String,
}

pub(super) fn apply_patch(ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
    let args: ApplyPatchArgs = parse_args(args)?;
    if args.input.trim().is_empty() {
        return Err(ToolError::InvalidArguments(
            "input must contain a patch.".into(),
        ));
    }
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let operations = parse_patch(&args.input).map_err(|(line, reason)| {
        ToolError::InvalidArguments(format!("Invalid patch at line {line}: {reason}"))
    })?;
    let plan = plan(ctx, operations)?;
    let _locks = crate::shared::file_locks::lock_paths(plan.iter().flat_map(|op| {
        std::iter::once(op.source.as_path())
            .chain(op.destination.iter().map(|(path, _)| path.as_path()))
    }));
    preflight(&plan, &ctx.cancel)?;
    let before = snapshots(&plan);
    let output = commit(&plan, &ctx.cancel)?;
    let mut diffs = Vec::new();
    for (path, label, original) in before {
        match std::fs::read_to_string(path) {
            Ok(after) => diffs.extend(compute_diffs(label, original.as_deref(), &after)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && original.is_some() => {
                diffs.extend(compute_diffs(label, original.as_deref(), ""));
            }
            Err(_) => {}
        }
    }
    Ok(ToolOutput::with_diffs(output, diffs))
}
