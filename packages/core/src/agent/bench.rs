//! Production tool worker for the offline refactor benchmark container.

use std::io::Write;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::AppConfig;
use crate::tools::{
    ApprovalDecision, ApprovalRequest, Approver, ProcessOutcome, ToolOutcome, ToolRegistry,
    Workspace,
};

const FRAME: &[u8] = b"OAKLET_BENCH ";

struct Allow;

impl Approver for Allow {
    fn approve<'a>(&'a self, _request: ApprovalRequest) -> BoxFuture<'a, ApprovalDecision> {
        Box::pin(async { ApprovalDecision::Allow })
    }
}

#[tokio::test]
#[ignore = "tool worker for the offline benchmark container"]
async fn refactor_worker() {
    let semantic_tool = std::env::var("OAKLET_BENCH_LSP").ok();
    let lsp = semantic_tool
        .as_ref()
        .map(|_| std::sync::Arc::new(crate::lsp::Lsp::new()));
    let mut registry = ToolRegistry::new_with_lsp(lsp.clone());
    if let (Some(tool), Some(lsp)) = (semantic_tool.as_deref(), lsp) {
        crate::tools::code::register_matching(&mut registry, lsp, |name| name == tool);
        assert!(
            registry.get(tool).is_some(),
            "benchmark code tool {tool} is unavailable"
        );
    }
    let (mut ctx, _root, _owner) = crate::tools::test_support::context("refactor-bench");
    ctx.workspace = Workspace::new(".").unwrap();
    let config = AppConfig {
        workspace: ctx.workspace.root().to_string_lossy().into_owned(),
        ..AppConfig::default()
    };
    let mut system = super::messages::system_prompt(&config, &registry, &[], None);
    if !ctx.workspace.root().join(".git").exists() {
        system.append("This fixture has no Git metadata. Use the edit tool's reported paths to identify its changes.");
    }
    write_frame(
        &json!({"system": system.render(), "tools": registry.schemas(), "semanticTool": semantic_tool}),
    );

    let mut input = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = input.next_line().await.unwrap() {
        let request: Value = serde_json::from_str(&line).unwrap();
        if request["stop"] == true {
            break;
        }
        let name = request["name"].as_str().unwrap();
        let mut outcome = registry
            .execute(
                &ctx,
                &Allow,
                name,
                request["id"].as_str().unwrap(),
                request["args"].clone(),
            )
            .await;
        if name == "run_command" && request["verification"] == true {
            format_verification(&mut outcome);
        }
        write_frame(&json!({
            "ok": outcome.ok, "output": outcome.output, "changed": !outcome.diffs.is_empty()
        }));
    }
}

fn format_verification(outcome: &mut ToolOutcome) {
    if !outcome.ok || outcome.outcome != Some(ProcessOutcome::Succeeded) {
        return;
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
    outcome.output.insert_str(
        0,
        "The requested Cargo command succeeded. Summarize using the edit's reported paths and this check. For an outstanding requirement, check only the relevant symbol or file. Skip optional style cleanup. Verify any further edit.\n\n",
    );
}

fn write_frame(value: &Value) {
    let mut output = std::io::stdout().lock();
    output.write_all(FRAME).unwrap();
    serde_json::to_writer(&mut output, value).unwrap();
    output.write_all(b"\n").unwrap();
    output.flush().unwrap();
}
