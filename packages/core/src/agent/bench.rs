//! Production tool worker for the offline refactor benchmark container.

use std::io::Write;
use std::time::Instant;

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
    if let (Some(tool), Some(lsp)) = (semantic_tool.as_deref(), lsp.clone()) {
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
        let started = Instant::now();
        let startup_before = lsp.as_ref().map_or(0, |lsp| lsp.startup_ms());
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
            "ok": outcome.ok, "output": outcome.output, "changed": !outcome.diffs.is_empty(),
            "toolMs": started.elapsed().as_millis(),
            "lspStartupDeltaMs": lsp.as_ref().map_or(0, |lsp| lsp.startup_ms()) - startup_before,
            "lspStartupMs": lsp.as_ref().map_or(0, |lsp| lsp.startup_ms()),
        }));
    }
}

fn format_verification(outcome: &mut ToolOutcome) {
    if !outcome.ok || outcome.outcome != Some(ProcessOutcome::Succeeded) {
        return;
    }
    let test_results = outcome
        .output
        .lines()
        .filter(|line| line.starts_with("test result: "))
        .collect::<Vec<_>>();
    if !test_results.is_empty() {
        outcome.output = test_results.join("\n");
    }
    outcome
        .output
        .insert_str(0, "The requested Cargo command succeeded.\n");
}

#[test]
fn successful_verification_keeps_test_summaries_without_build_output() {
    let mut outcome = ToolOutcome {
        ok: true,
        output: "Command succeeded.\nrunning 1 test\ntest behavior ... ok\ntest result: ok. 1 passed; 0 failed\n   Compiling fixture\n     Running tests/behavior.rs".into(),
        outcome: Some(ProcessOutcome::Succeeded),
        ..ToolOutcome::failure(String::new())
    };
    format_verification(&mut outcome);
    assert!(
        outcome
            .output
            .contains("test result: ok. 1 passed; 0 failed")
    );
    assert!(!outcome.output.contains("Compiling fixture"));
    assert!(!outcome.output.contains("test behavior ... ok"));
}

fn write_frame(value: &Value) {
    let mut output = std::io::stdout().lock();
    output.write_all(FRAME).unwrap();
    serde_json::to_writer(&mut output, value).unwrap();
    output.write_all(b"\n").unwrap();
    output.flush().unwrap();
}
