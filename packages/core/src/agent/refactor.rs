use std::path::Path;

use serde_json::Value;

use crate::lsp::Language;
use crate::tools::{ProcessOutcome, ToolOutcome, Workspace, code::RefactorFocus};

use super::{ToolCall, step::Reply};

#[derive(Clone, Copy)]
pub(super) struct RefactorRequest {
    tool: &'static str,
    check: Option<&'static [&'static str]>,
}

impl RefactorRequest {
    pub(super) fn from_input(input: &[Value], workspace: &Workspace) -> Option<Self> {
        let message = input.last().filter(|message| message["role"] == "user")?;
        let text = message["content"].as_str()?.trim_start();
        let first = text.lines().next()?.to_ascii_lowercase();
        let first = first.strip_prefix("please ").unwrap_or(&first);
        let first = first.strip_prefix('请').unwrap_or(first).trim_start();
        // shortcut: focus only direct requests with a quoted source path; keep the full catalog for other phrasing.
        let tool = if first.starts_with("rename ") || first.starts_with("重命名") {
            "code_rename"
        } else if first.starts_with("inline ") || first.starts_with("内联") {
            "code_action"
        } else if (first.starts_with("extract ")
            && first.contains("function")
            && !first.contains("trait"))
            || (first.starts_with("提取") && first.contains("函数"))
        {
            "code_extract_function"
        } else {
            return None;
        };
        let language = text.split('`').skip(1).step_by(2).find_map(|path| {
            let language = Language::for_path(Path::new(path))?;
            workspace.resolve(path).ok()?.is_file().then_some(language)
        })?;
        if tool != "code_rename" && language != Language::Rust {
            return None;
        }
        let text = text.to_ascii_lowercase();
        let forbid_check = ["do not run", "don't run", "不要运行", "无需运行"]
            .iter()
            .any(|phrase| text.contains(phrase));
        let check = if forbid_check {
            None
        } else {
            text.split(['.', '\n', '。']).find_map(|sentence| {
                let line = sentence.trim_start();
                let line = line.strip_prefix("please ").unwrap_or(line);
                let line = line.strip_prefix('请').unwrap_or(line).trim_start();
                let requested = line
                    .strip_prefix("run ")
                    .or_else(|| line.strip_prefix("运行"))?
                    .trim_start();
                let command = match requested.strip_prefix('`') {
                    Some(quoted) => {
                        let (command, suffix) = quoted.split_once('`')?;
                        if !matches!(suffix.trim(), "" | "when you are done") {
                            return None;
                        }
                        command
                    }
                    None => requested,
                };
                match command.trim() {
                    "cargo test" => Some(&["test"][..]),
                    "cargo test --workspace" => Some(&["test", "--workspace"][..]),
                    "cargo check" => Some(&["check"][..]),
                    "cargo check --workspace" => Some(&["check", "--workspace"][..]),
                    _ => None,
                }
            })
        };
        Some(Self { tool, check })
    }

    pub(super) fn start(self) -> RefactorFocus {
        RefactorFocus::ReadOrEdit(self.tool)
    }

    pub(super) fn next(
        self,
        focus: RefactorFocus,
        edit: Option<bool>,
        located_symbols: bool,
        all_calls_unavailable: bool,
    ) -> Option<RefactorFocus> {
        if edit == Some(true)
            && let Some(args) = self.check
            && !matches!(focus, RefactorFocus::Verify(_))
        {
            return Some(RefactorFocus::Verify(args));
        }
        if edit.is_none() {
            return match focus {
                RefactorFocus::ReadOrEdit("code_rename") if !located_symbols => {
                    Some(RefactorFocus::RenameOrLocate)
                }
                RefactorFocus::ReadOrEdit(tool) => Some(RefactorFocus::Edit(tool)),
                RefactorFocus::RenameOrLocate if located_symbols => {
                    Some(RefactorFocus::Edit("code_rename"))
                }
                RefactorFocus::Edit("code_rename") if all_calls_unavailable => {
                    Some(RefactorFocus::RetryRename)
                }
                _ => None,
            };
        }
        None
    }
}

pub(super) fn verification(focus: Option<RefactorFocus>, run_id: &str) -> Option<Reply> {
    let RefactorFocus::Verify(args) = focus? else {
        return None;
    };
    Some(Reply {
        content: String::new(),
        reasoning: String::new(),
        calls: vec![ToolCall {
            id: format!("refactor-check-{run_id}"),
            name: "run_command".into(),
            arguments: serde_json::json!({"command":"cargo", "arguments":args}).to_string(),
            extra_content: None,
        }],
        usage: None,
    })
}

/// Compact only successful foreground checks. Keep diagnostics, target names and
/// test totals, including filtered/ignored counts and zero-test targets.
pub(super) fn verified_edit(outcome: &mut ToolOutcome) -> Option<&'static str> {
    if !outcome.ok || outcome.outcome != Some(ProcessOutcome::Succeeded) {
        return None;
    }
    if outcome
        .output
        .lines()
        .any(|line| line.starts_with("test result: ok."))
    {
        outcome.output = outcome
            .output
            .lines()
            .filter(|line| {
                !line.is_empty() && !(line.starts_with("test ") && line.ends_with(" ... ok"))
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    Some(
        "The requested Cargo command succeeded. Summarize using the edit's reported paths and this check. For an outstanding requirement, check only the relevant symbol or file. Skip optional style cleanup. Verify any further edit.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focuses_direct_requests_and_restores_tools_after_the_check() {
        let (ctx, root, _owner) = crate::tools::test_support::context("refactor-request");
        std::fs::write(root.join("node.rs"), "struct Node;").unwrap();
        let request = |text: &str| {
            RefactorRequest::from_input(
                &[serde_json::json!({"role":"user","content":text})],
                &ctx.workspace,
            )
        };
        let rename = request("Rename Node in `node.rs` to AstNode. Run `cargo test`.").unwrap();
        let start = rename.start();
        assert_eq!(start, RefactorFocus::ReadOrEdit("code_rename"));
        let lookup = rename.next(start, None, false, false).unwrap();
        assert_eq!(lookup, RefactorFocus::RenameOrLocate);
        assert_eq!(rename.next(lookup, None, false, false), None);
        let edit = rename.next(lookup, None, true, false).unwrap();
        assert_eq!(edit, RefactorFocus::Edit("code_rename"));
        assert_eq!(rename.next(start, None, true, false), Some(edit));
        assert_eq!(rename.next(edit, None, true, false), None);
        let retry = rename.next(edit, None, false, true).unwrap();
        assert_eq!(retry, RefactorFocus::RetryRename);
        assert_eq!(rename.next(retry, None, false, true), None);
        assert_eq!(
            rename.next(retry, Some(true), false, false),
            rename.next(edit, Some(true), false, false)
        );
        let verify = rename.next(edit, Some(true), false, false).unwrap();
        assert_eq!(verify, RefactorFocus::Verify(&["test"]));
        let reply = verification(Some(verify), "run-1").unwrap();
        assert_eq!(reply.calls[0].name, "run_command");
        assert_eq!(
            serde_json::from_str::<Value>(&reply.calls[0].arguments).unwrap(),
            serde_json::json!({"command":"cargo","arguments":["test"]})
        );
        let recorded = super::super::messages::assistant_message(
            &reply.content,
            &reply.reasoning,
            &reply.calls,
        );
        let replayed = crate::context::request_messages(&[recorded]);
        assert_eq!(replayed[0]["reasoning_content"], "");
        assert_eq!(
            replayed[0]["tool_calls"][0]["function"]["name"],
            "run_command"
        );
        assert_eq!(rename.next(verify, None, false, false), None);
        assert_eq!(rename.next(start, Some(false), false, false), None);
        assert_eq!(rename.next(lookup, Some(false), true, false), None);
        assert_eq!(rename.next(edit, Some(false), false, false), None);
        assert!(request("Explain how to rename Node in `node.rs`.").is_none());
        assert!(request("Rename Node in `missing.rs`.").is_none());
        assert!(request("Extract a trait in `node.rs`.").is_none());
        assert!(
            !request("重命名 `node.rs` 中的 Node。不要运行 cargo test。")
                .unwrap()
                .check
                .is_some()
        );
        assert!(
            request("Rename Node in `node.rs`. Run cargo test. Do not run tests for this change.")
                .unwrap()
                .check
                .is_none()
        );
        assert!(
            request("Rename Node in `node.rs`. Run `cargo test --features api`.")
                .unwrap()
                .check
                .is_none()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completion_guidance_requires_a_successful_foreground_check() {
        for (ok, status, completed) in [
            (true, ProcessOutcome::Succeeded, true),
            (false, ProcessOutcome::Exited { code: 1 }, false),
            (false, ProcessOutcome::Denied, false),
            (
                true,
                ProcessOutcome::Running {
                    job_id: "job".into(),
                },
                false,
            ),
        ] {
            let mut outcome = ToolOutcome::failure_with_outcome(
                "test behavior ... ok\ntest result: ok. 1 passed\nRunning tests/behavior.rs",
                Some(status),
            );
            outcome.ok = ok;
            assert_eq!(verified_edit(&mut outcome).is_some(), completed);
            assert_eq!(outcome.output.contains("test behavior ... ok"), !completed);
            assert!(
                outcome
                    .output
                    .contains("1 passed\nRunning tests/behavior.rs")
            );
        }
    }
}
