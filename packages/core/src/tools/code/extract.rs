use std::collections::HashSet;
use std::ops::Range;

use futures_util::future::BoxFuture;
use lsp_types::Position;
use serde::Deserialize;
use serde_json::{Value, json};
use tree_sitter::{Node, Tree};

use crate::lsp::documents;
use crate::syntax::{Grammar, MAX_SOURCE_BYTES};
use crate::tools::{
    Cancel, Tool, ToolContext, ToolError, ToolOutput, compute_diffs, parse_args, write_atomic,
};

pub(super) struct ExtractFunction;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    line: u32,
    column: u32,
    end_line: Option<u32>,
    end_column: Option<u32>,
    name: String,
    parameters: Vec<Parameter>,
    return_type: String,
    return_expression: Option<String>,
    caller: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Parameter {
    name: String,
    #[serde(rename = "type")]
    ty: String,
    argument: String,
}

impl Tool for ExtractFunction {
    fn name(&self) -> &str {
        "code_extract_function"
    }

    fn description(&self) -> &str {
        "Extract a Rust free function's let initializer or contiguous tail into a sibling helper with the requested signature. Moves the selected code and replaces captured paths with the corresponding parameters."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "Saved Rust source file."},
                "line": {"type": "integer", "minimum": 1, "description": "First line to move into the helper, 1-based. Leave statements used by caller outside the selection."},
                "column": {"type": "integer", "minimum": 1, "description": "First selected Unicode character column, 1-based."},
                "end_line": {"type": "integer", "minimum": 1, "description": "Explicit end line, 1-based. Omit both end coordinates to select through the enclosing function's tail expression."},
                "end_column": {"type": "integer", "minimum": 1, "description": "Exclusive end Unicode character column, 1-based. Supply together with end_line for a let initializer."},
                "name": {"type": "string", "description": "Name of the new free function."},
                "parameters": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string", "description": "Name inside the helper."},
                            "type": {"type": "string", "description": "Rust parameter type."},
                            "argument": {"type": "string", "description": "Local identifier or field path at the call site, such as row.value."}
                        },
                        "required": ["name", "type", "argument"],
                        "additionalProperties": false
                    }
                },
                "return_type": {"type": "string", "description": "Rust return type of the helper."},
                "return_expression": {"type": "string", "description": "Optional expression evaluated inside the new helper. Use helper parameters and moved locals. The $call placeholder belongs in caller."},
                "caller": {"type": "string", "description": "Optional Rust expression that embeds the generated call exactly once using $call. For example, format!(\"{label}: {}\", $call). Defaults to $call."}
            },
            "required": ["path", "line", "column", "name", "parameters", "return_type"],
            "additionalProperties": false
        })
    }

    fn guidance(&self) -> &str {
        "Use code_extract_function when a Rust task specifies a helper signature. For a free function's tail, provide the start and omit both end coordinates. For a let initializer, provide the exact start and end. Use return_expression and caller when part of the original expression stays in the caller. Verify with the relevant Cargo test."
    }

    fn summary(&self, args: &Value) -> String {
        args["path"].as_str().unwrap_or_default().into()
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(args)?;
            let path = ctx.workspace.resolve(&args.path)?;
            ctx.workspace.ensure_writable(&path)?;
            if Grammar::for_path(&path.to_string_lossy()) != Some(Grammar::Rust) || !path.is_file()
            {
                return Err(invalid("Expected an existing Rust source file."));
            }
            let source = documents::read(ctx.workspace.root(), &path)
                .await
                .map_err(super::failure)?;
            let updated = extract(&source, &args, &ctx.cancel)?;
            if documents::read(ctx.workspace.root(), &path)
                .await
                .map_err(super::failure)?
                != source
            {
                return Err(ToolError::Failed(
                    "The source changed during extraction. Read the current file and retry.".into(),
                ));
            }
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            write_atomic(&path, &updated, false)?;
            let display = ctx.workspace.relative(&path).display().to_string();
            Ok(ToolOutput::with_diffs(
                format!("Extracted {} into {}.", args.name, display),
                compute_diffs(&display, Some(&source), &updated),
            ))
        })
    }
}

fn invalid(message: &str) -> ToolError {
    ToolError::InvalidArguments(message.into())
}

fn parse(source: &str, cancel: &Cancel) -> Result<Tree, ToolError> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(invalid("Rust source exceeds the extraction size limit."));
    }
    let parsed = Grammar::Rust.parse(source, || cancel.is_cancelled());
    if cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let tree = parsed.map_err(ToolError::Failed)?;
    if tree.root_node().has_error() {
        return Err(invalid(
            "The source or proposed extraction contains invalid Rust syntax.",
        ));
    }
    Ok(tree)
}

fn identifier(name: &str) -> bool {
    let name = name.strip_prefix("r#").unwrap_or(name);
    name != "_"
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn items(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let count = node.named_child_count();
    (0..count)
        .filter_map(move |index| node.named_child(index as u32))
        .filter(|child| !child.is_extra())
}

fn enclosing_function(mut node: Node<'_>) -> Option<Node<'_>> {
    while node.kind() != "function_item" {
        node = node.parent()?;
    }
    Some(node)
}

fn tail_selection_error(source: &str, tail: Node<'_>) -> ToolError {
    let end = documents::end(&source[..tail.end_byte()], "utf-32");
    invalid(&format!(
        "For the function tail, use end_line {} and exclusive end_column {}. Start at the first whole statement to move inside the function body. For a let initializer, select only its complete value.",
        end.line + 1,
        end.character + 1
    ))
}

fn extract(source: &str, args: &Args, cancel: &Cancel) -> Result<String, ToolError> {
    let tree = parse(source, cancel)?;
    let root = tree.root_node();
    let start = position(source, args.line, args.column)?;
    let tail = || {
        root.named_descendant_for_byte_range(start, start)
            .and_then(enclosing_function)
            .and_then(|function| function.child_by_field_name("body"))
            .and_then(|body| items(body).last())
    };
    let end = match (args.end_line, args.end_column) {
        (Some(line), Some(column)) => position(source, line, column)
            .map_err(|error| tail().map_or(error, |tail| tail_selection_error(source, tail)))?,
        (None, None) => tail()
            .ok_or_else(|| {
                invalid("Start the selection inside a Rust function with a tail expression.")
            })?
            .end_byte(),
        _ => {
            return Err(invalid(
                "Provide both end_line and end_column, or omit both for the function tail.",
            ));
        }
    };
    let selection = source
        .get(start..end)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| {
            invalid("Select a let initializer or complete Rust statements ending at the caller's tail expression.")
        })?;
    let start = start + selection.len() - selection.trim_start().len();
    let end = start + selection.trim().len();
    let selection = root
        .named_descendant_for_byte_range(start, end)
        .ok_or_else(|| invalid("The selection is outside a Rust function."))?;
    let function = enclosing_function(selection)
        .ok_or_else(|| invalid("The selection is outside a Rust function."))?;
    let module = function
        .parent()
        .filter(|parent| {
            parent.kind() == "source_file"
                || parent
                    .parent()
                    .is_some_and(|owner| owner.kind() == "mod_item")
        })
        .ok_or_else(|| invalid("Extract from a module-level Rust function."))?;
    if items(module)
        .take_while(|item| *item != function)
        .last()
        .is_some_and(|prev| prev.kind() == "attribute_item")
    {
        return Err(invalid(
            "Extraction from an attributed function requires a manual edit.",
        ));
    }
    if items(module)
        .filter_map(|item| item.child_by_field_name("name"))
        .any(|name| {
            source[name.byte_range()].trim_start_matches("r#") == args.name.trim_start_matches("r#")
        })
    {
        return Err(invalid(
            "The helper name is already declared in this module.",
        ));
    }
    let body = function
        .child_by_field_name("body")
        .ok_or_else(|| invalid("Expected a function body."))?;
    let initializer = selection.byte_range() == (start..end)
        && selection.parent().is_some_and(|parent| {
            parent.kind() == "let_declaration"
                && parent.child_by_field_name("value") == Some(selection)
                && parent.parent() == Some(body)
        });
    // shortcut: move whole statements only at the tail to avoid exporting locals; use LSP data flow for middle statements.
    let selected: Vec<_> = if initializer {
        vec![selection]
    } else {
        items(body)
            .skip_while(|child| child.start_byte() < start)
            .collect()
    };
    let last = selected
        .last()
        .ok_or_else(|| invalid("Select a complete let initializer or the function's tail."))?;
    if last.end_byte() != end {
        return Err(tail_selection_error(source, *last));
    }
    if selected[0].start_byte() != start
        || !selected[..selected.len() - 1]
            .iter()
            .all(|node| matches!(node.kind(), "let_declaration" | "expression_statement"))
    {
        return Err(invalid(
            "Start the selection at a whole statement or the tail expression.",
        ));
    }
    expression(&source[last.byte_range()], cancel)?;

    let signature = signature(args, cancel)?;
    let replacement = caller(args, cancel)?;
    let mut moved = source[start..end].to_owned();
    let retained_end = if args.return_expression.is_some() {
        last.start_byte()
    } else {
        end
    };
    let mut edits = capture_edits(source, &selected, args, retained_end)?;
    if let Some(result) = &args.return_expression {
        let tree = expression(result, cancel)?;
        if result.match_indices("$call").any(|(start, placeholder)| {
            let start = EXPRESSION_PREFIX.len() + start;
            let end = start + placeholder.len();
            // Macro invocations parse the dollar and identifier as separate tokens.
            tree.root_node()
                .descendant_for_byte_range(start, start + 1)
                .is_some_and(|node| {
                    node.kind() == "$"
                        && node
                            .next_sibling()
                            .is_some_and(|name| name.byte_range() == (start + 1..end))
                })
        }) {
            return Err(invalid(
                "Use $call in caller. Set return_expression to the value computed inside the new helper.",
            ));
        }
        edits.retain(|(range, _)| range.start < last.start_byte());
        edits.push((last.byte_range(), result.trim()));
    }
    edits.sort_unstable_by_key(|(range, _)| range.start);
    for (range, text) in edits.into_iter().rev() {
        moved.replace_range(range.start - start..range.end - start, text);
    }

    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let indent = indentation(source, function.start_byte());
    let mut body_indent = indentation(source, start).to_owned();
    if body_indent.len() <= indent.len() {
        body_indent = format!("{indent}    ");
    }
    let helper = format!(
        "{newline}{newline}{indent}{signature} {{{newline}{body_indent}{moved}{newline}{indent}}}"
    );
    let mut updated = source.to_owned();
    updated.insert_str(function.end_byte(), &helper);
    updated.replace_range(start..end, &replacement);
    parse(&updated, cancel)?;
    Ok(updated)
}

fn position(source: &str, line: u32, column: u32) -> Result<usize, ToolError> {
    if line == 0 || column == 0 {
        return Err(invalid("Lines and columns are 1-based."));
    }
    documents::offset(source, Position::new(line - 1, column - 1), "utf-32").map_err(super::failure)
}

fn indentation(source: &str, offset: usize) -> &str {
    let prefix = source[..offset].rsplit('\n').next().unwrap_or_default();
    if prefix.chars().all(|c| c == ' ' || c == '\t') {
        prefix
    } else {
        ""
    }
}

fn signature(args: &Args, cancel: &Cancel) -> Result<String, ToolError> {
    let mut names = HashSet::new();
    let mut arguments = HashSet::new();
    if !identifier(&args.name)
        || !args.parameters.iter().all(|param| {
            identifier(&param.name)
                && names.insert(param.name.trim_start_matches("r#"))
                && arguments.insert(param.argument.as_str())
                && param.argument.split('.').all(identifier)
        })
    {
        return Err(invalid(
            "Use distinct parameter names and captured identifiers or field paths.",
        ));
    }
    let parameters: Vec<_> = args
        .parameters
        .iter()
        .map(|param| format!("{}: {}", param.name, param.ty.trim()))
        .collect();
    let result = args.return_type.trim();
    let signature = format!("fn {}({}) -> {result}", args.name, parameters.join(", "));
    let stub = format!("{signature} {{}}");
    let tree = parse(&stub, cancel)?;
    let root = tree.root_node();
    let function = root
        .named_child(0)
        .filter(|function| {
            function.kind() == "function_item"
                && function.end_byte() == stub.len()
                && root.named_child_count() == 1
        })
        .ok_or_else(|| invalid("Expected a single Rust function signature."))?;
    let params = function.child_by_field_name("parameters").unwrap();
    if !items(params)
        .map(|param| &stub[param.byte_range()])
        .eq(parameters.iter().map(String::as_str))
        || function
            .child_by_field_name("return_type")
            .is_none_or(|node| &stub[node.byte_range()] != result)
    {
        return Err(invalid(
            "Provide one Rust type for each parameter and for the return value.",
        ));
    }
    Ok(signature)
}

const EXPRESSION_PREFIX: &str = "fn __oaklet_expression() { let _ = (\n";

fn expression(text: &str, cancel: &Cancel) -> Result<Tree, ToolError> {
    let wrapped = format!("{EXPRESSION_PREFIX}{text}\n); }}");
    let tree = parse(&wrapped, cancel)?;
    let root = tree.root_node();
    let statement = root
        .named_child(0)
        .and_then(|function| function.child_by_field_name("body"))
        .filter(|body| root.named_child_count() == 1 && body.named_child_count() == 1)
        .and_then(|body| body.named_child(0));
    if statement
        .and_then(|stmt| stmt.child_by_field_name("value"))
        .is_none_or(|value| {
            value.kind() != "parenthesized_expression" || value.end_byte() != wrapped.len() - 3
        })
    {
        return Err(invalid("Expected one Rust expression."));
    }
    Ok(tree)
}

fn caller(args: &Args, cancel: &Cancel) -> Result<String, ToolError> {
    let template = args.caller.as_deref().unwrap_or("$call").trim();
    let (before, after) = template
        .split_once("$call")
        .filter(|(_, after)| !after.contains("$call"))
        .ok_or_else(|| invalid("The caller expression must contain $call exactly once."))?;
    let marker = "__oaklet_extracted_call";
    let tree = expression(&format!("{before}{marker}{after}"), cancel)?;
    let start = EXPRESSION_PREFIX.len() + before.len();
    let range = start..start + marker.len();
    if tree
        .root_node()
        .descendant_for_byte_range(range.start, range.end)
        .is_none_or(|node| node.kind() != "identifier" || node.byte_range() != range)
    {
        return Err(invalid(
            "Place $call where the caller needs a Rust expression.",
        ));
    }
    let arguments = args
        .parameters
        .iter()
        .map(|param| param.argument.as_str())
        .collect::<Vec<_>>();
    Ok(format!(
        "{before}self::{}({}){after}",
        args.name,
        arguments.join(", ")
    ))
}

fn capture_edits<'a>(
    source: &str,
    selected: &[Node<'_>],
    args: &'a Args,
    retained_end: usize,
) -> Result<Vec<(Range<usize>, &'a str)>, ToolError> {
    let mut pending = selected.to_vec();
    let mut edits = Vec::new();
    while let Some(node) = pending.pop() {
        if matches!(
            node.kind(),
            "return_expression"
                | "try_expression"
                | "break_expression"
                | "continue_expression"
                | "await_expression"
                | "yield_expression"
                | "closure_expression"
                | "async_block"
                | "match_expression"
                | "for_expression"
                | "let_condition"
                | "function_item"
        ) {
            return Err(invalid(
                "The selection contains nested bindings or control flow that needs manual extraction.",
            ));
        }
        if node.kind() == "let_declaration" {
            let pattern = node.child_by_field_name("pattern").unwrap();
            let name = &source[pattern.byte_range()];
            if pattern.kind() != "identifier"
                || args.parameters.iter().any(|param| {
                    param.name.trim_start_matches("r#") == name.trim_start_matches("r#")
                        || param
                            .argument
                            .split('.')
                            .next()
                            .unwrap()
                            .trim_start_matches("r#")
                            == name.trim_start_matches("r#")
                })
            {
                return Err(invalid(
                    "The extraction has a local binding that may shadow a parameter.",
                ));
            }
            pending.extend(items(node).filter(|child| *child != pattern));
        } else if matches!(node.kind(), "identifier" | "field_expression")
            && let Some(param) = args
                .parameters
                .iter()
                .find(|param| param.argument == source[node.byte_range()])
        {
            edits.push((node.byte_range(), param.name.as_str()));
        } else if node.kind() == "identifier" && node.start_byte() < retained_end {
            let name = &source[node.byte_range()];
            if args.parameters.iter().any(|param| {
                param.argument.split_once('.').is_some_and(|(root, _)| {
                    root.trim_start_matches("r#") == name.trim_start_matches("r#")
                })
            }) {
                let line = documents::end(&source[..node.start_byte()], "utf-32").line + 1;
                return Err(invalid(&format!(
                    "The selected code still uses `{name}` on line {line}, but only fields of it are passed to the helper. Keep the statement in the caller or add the needed parameter."
                )));
            }
        } else if !matches!(node.kind(), "macro_invocation" | "scoped_identifier") {
            pending.extend(items(node));
        }
    }
    Ok(edits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolRegistry;
    use crate::tools::test_support::{Allow, context};

    #[test]
    fn extracts_a_let_initializer_with_unicode_columns_and_ordered_parameters() {
        let (_owner, cancel) = crate::tools::CancelHandle::new();
        let source =
            "fn total(x: i64, y: i64) -> i64 {\r\n    let résumé = x - y;\r\n    résumé\r\n}\r\n";
        let column = "    let résumé = ".chars().count() + 1;
        let args: Args = parse_args(json!({
            "path": "lib.rs", "line": 2, "column": column, "end_line": 2, "end_column": column + 5,
            "name": "difference", "parameters": [
                {"name": "left", "type": "i64", "argument": "x"},
                {"name": "right", "type": "i64", "argument": "y"}
            ],
            "return_type": "i64"
        }))
        .unwrap();
        let updated = extract(source, &args, &cancel).unwrap();
        assert!(updated.contains("let résumé = self::difference(x, y);"));
        assert!(
            updated
                .contains("fn difference(left: i64, right: i64) -> i64 {\r\n    left - right\r\n}")
        );
    }

    #[tokio::test]
    async fn extracts_a_typed_helper_and_leaves_caller_formatting_in_place() {
        let (ctx, root, _owner) = context("extract-function");
        let path = root.join("render.rs");
        let source = r#"pub fn render_row(row: &Row) -> String {
    let label = row.label.trim();
    let sign = if row.value < 0 { "-" } else { "+" };
    let magnitude = row.value.abs();
    format!("{label}: {sign}{magnitude}")
}
"#;
        std::fs::write(&path, source).unwrap();
        let mut registry = ToolRegistry::new();
        registry.push(Box::new(ExtractFunction));
        let args = json!({
            "path": "render.rs", "line": 3, "column": 5, "end_line": 6, "end_column": 1,
            "name": "format_value", "parameters": [{"name": "value", "type": "i64", "argument": "row.value"}],
            "return_type": "String", "return_expression": r#"format!("{sign}{magnitude}")"#,
            "caller": r#"format!("{label}: {}", $call)"#
        });
        for (line, column) in [(3, 33), (3, 42), (1, 42)] {
            let mut partial = args.clone();
            partial["line"] = json!(line);
            partial["end_line"] = json!(4);
            partial["end_column"] = json!(column);
            let refused = registry
                .execute(&ctx, &Allow, "code_extract_function", "partial", partial)
                .await;
            assert!(!refused.ok);
            assert!(
                refused
                    .output
                    .contains("end_line 5 and exclusive end_column 42"),
                "{}",
                refused.output
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        }

        let mut invalid = args.clone();
        invalid["caller"] = json!(r#"format!("$call")"#);
        let refused = registry
            .execute(&ctx, &Allow, "code_extract_function", "invalid", invalid)
            .await;
        assert!(!refused.ok);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        let mut misplaced_call = args.clone();
        misplaced_call.as_object_mut().unwrap().remove("caller");
        misplaced_call["return_expression"] = json!(r#"format!("{label}: {}", $call)"#);
        let refused = registry
            .execute(
                &ctx,
                &Allow,
                "code_extract_function",
                "misplaced-call",
                misplaced_call,
            )
            .await;
        assert!(!refused.ok);
        assert!(
            refused.output.contains("Use $call in caller."),
            "{}",
            refused.output
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        let mut literal: Args = parse_args(args.clone()).unwrap();
        literal.return_expression = Some(r#"format!("$call")"#.into());
        assert!(extract(source, &literal, &ctx.cancel).is_ok());

        let mut includes_label = args.clone();
        includes_label["line"] = json!(2);
        let refused = registry
            .execute(
                &ctx,
                &Allow,
                "code_extract_function",
                "unmapped-field",
                includes_label,
            )
            .await;
        assert!(!refused.ok);
        assert!(
            refused.output.contains("still uses `row` on line 2"),
            "{}",
            refused.output
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        let mut implicit_end: Args = parse_args(args.clone()).unwrap();
        let explicit_end = extract(source, &implicit_end, &ctx.cancel).unwrap();
        implicit_end.end_line = None;
        let missing_column_pair = extract(source, &implicit_end, &ctx.cancel).unwrap_err();
        assert!(
            missing_column_pair
                .to_string()
                .contains("Provide both end_line and end_column")
        );
        implicit_end.end_column = None;
        assert_eq!(
            extract(source, &implicit_end, &ctx.cancel).unwrap(),
            explicit_end
        );

        let result = registry
            .execute(
                &ctx,
                &Allow,
                "code_extract_function",
                "extract",
                args.clone(),
            )
            .await;
        assert!(result.ok, "{}", result.output);
        assert!(!result.diffs.is_empty());
        let updated = std::fs::read_to_string(&path).unwrap();
        assert!(updated.contains(r#"format!("{label}: {}", self::format_value(row.value))"#));
        assert!(updated.contains("fn format_value(value: i64) -> String"));
        assert!(updated.contains("let magnitude = value.abs();"));
        assert!(updated.contains(r#"format!("{sign}{magnitude}")"#));

        let repeated = registry
            .execute(&ctx, &Allow, "code_extract_function", "duplicate", args)
            .await;
        assert!(!repeated.ok);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), updated);
        std::fs::remove_dir_all(root).unwrap();
    }
}
