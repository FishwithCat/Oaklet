//! Production tool worker for the offline refactor benchmark container.

use std::io::Write;
use std::time::Instant;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::AppConfig;
use crate::tools::{ApprovalDecision, ApprovalRequest, Approver, ToolRegistry, Workspace};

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
    let lsp = (std::env::var("OAKLET_BENCH_LSP").as_deref() == Ok("1"))
        .then(|| std::sync::Arc::new(crate::lsp::Lsp::new()));
    let lsp_enabled = lsp
        .as_ref()
        .is_some_and(|lsp| lsp.available_for(crate::lsp::Language::Rust));
    let registry = ToolRegistry::new_with_lsp(lsp.clone());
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
        &json!({"system": system.render(), "tools": registry.schemas(), "lspEnabled": lsp_enabled}),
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
        let queries_before = lsp.as_ref().map_or(0, |lsp| lsp.completed_queries());
        let outcome = registry
            .execute(
                &ctx,
                &Allow,
                name,
                request["id"].as_str().unwrap(),
                request["args"].clone(),
            )
            .await;
        write_frame(&json!({
            "ok": outcome.ok, "output": outcome.output, "changed": !outcome.diffs.is_empty(),
            "toolMs": started.elapsed().as_millis(),
            "lspStartupDeltaMs": lsp.as_ref().map_or(0, |lsp| lsp.startup_ms()) - startup_before,
            "lspStartupMs": lsp.as_ref().map_or(0, |lsp| lsp.startup_ms()),
            "lspQueries": lsp.as_ref().map_or(0, |lsp| lsp.completed_queries()) - queries_before,
        }));
    }
}

fn write_frame(value: &Value) {
    let mut output = std::io::stdout().lock();
    output.write_all(FRAME).unwrap();
    serde_json::to_writer(&mut output, value).unwrap();
    output.write_all(b"\n").unwrap();
    output.flush().unwrap();
}
