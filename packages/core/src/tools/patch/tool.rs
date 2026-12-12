//! The `apply_patch` tool adapter: arguments, previews, and the entry point.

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

/// Applied diffs for every file the completed patch touched.
fn applied_diffs(plan: &[ResolvedPatch], before: &[Option<String>]) -> Vec<FileDiff> {
    let mut diffs = Vec::new();
    for (operation, before) in plan.iter().zip(before) {
        match &operation.operation {
            PatchOperation::Add { content, .. } => {
                let after =
                    std::fs::read_to_string(&operation.source).unwrap_or_else(|_| content.clone());
                diffs.extend(compute_diffs(&operation.source_display, None, &after));
            }
            PatchOperation::Delete { .. } => {
                if let Some(before) = before {
                    diffs.extend(compute_diffs(&operation.source_display, Some(before), ""));
                }
            }
            PatchOperation::Update { move_to: None, .. } => {
                if let Some(before) = before
                    && let Ok(after) = std::fs::read_to_string(&operation.source)
                {
                    diffs.extend(compute_diffs(
                        &operation.source_display,
                        Some(before),
                        &after,
                    ));
                }
            }
            PatchOperation::Update {
                move_to: Some(_), ..
            } => {
                if let Some(before) = before {
                    if let Some((destination, display)) = &operation.destination
                        && let Ok(after) = std::fs::read_to_string(destination)
                    {
                        diffs.extend(compute_diffs(display, Some(before), &after));
                    }
                    diffs.extend(compute_diffs(&operation.source_display, Some(before), ""));
                }
            }
        }
    }
    diffs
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
    let before = plan
        .iter()
        .map(|operation| std::fs::read_to_string(&operation.source).ok())
        .collect::<Vec<_>>();
    let output = commit(&plan, &ctx.cancel)?;
    Ok(ToolOutput::with_diffs(
        output,
        applied_diffs(&plan, &before),
    ))
}
