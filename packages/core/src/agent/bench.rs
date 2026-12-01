//! Ignored refactor-baseline probe.
//!
//! One invocation runs one scenario against one disposable workspace and
//! writes a JSON trace. The probe reuses the production tool registry,
//! schemas, guidance, and system prompt. It does not use the Tauri run loop,
//! so compaction, approvals, MCP servers, and transcript persistence are out
//! of scope; this is a tool-behavior baseline, not a product walkthrough.

use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::AppConfig;
use crate::tools::{ApprovalDecision, ApprovalRequest, Approver, ToolRegistry, Workspace};

struct Allow;

impl Approver for Allow {
    fn approve<'a>(&'a self, _request: ApprovalRequest) -> BoxFuture<'a, ApprovalDecision> {
        Box::pin(async { ApprovalDecision::Allow })
    }
}

#[tokio::test]
#[ignore = "runs a real model against a disposable workspace; set OAKLET_BENCH to a spec file"]
async fn refactor_baseline() {
    let spec_path = std::env::var("OAKLET_BENCH").expect("OAKLET_BENCH");
    let spec: Value = serde_json::from_str(&std::fs::read_to_string(&spec_path).unwrap()).unwrap();
    let out = Path::new(spec["out"].as_str().unwrap()).to_path_buf();
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let value = match run(&spec).await {
        Ok(value) => value,
        Err(error) => json!({ "error": error }),
    };
    std::fs::write(out, serde_json::to_string_pretty(&value).unwrap()).unwrap();
}

async fn run(spec: &Value) -> Result<Value, String> {
    let workspace = spec["workspace"].as_str().ok_or("workspace")?;
    let prompt = spec["prompt"].as_str().ok_or("prompt")?;
    let max_steps = spec["maxSteps"].as_u64().unwrap_or(40) as usize;
    let api_key = std::env::var("OAKLET_BENCH_API_KEY")
        .ok()
        .or_else(|| spec["apiKey"].as_str().map(str::to_string))
        .ok_or("apiKey")?;
    let defaults = AppConfig::default();
    let config = AppConfig {
        workspace: workspace.to_string(),
        base_url: spec["baseUrl"].as_str().ok_or("baseUrl")?.to_string(),
        api_key,
        model: spec["model"].as_str().ok_or("model")?.to_string(),
        context_window: spec["contextWindow"]
            .as_u64()
            .map(|window| window as usize)
            .unwrap_or(defaults.context_window),
        ..defaults
    };

    let mut registry = ToolRegistry::new();
    if std::env::var_os("OAKLET_BENCH_LSP").is_some() {
        let lsp = std::sync::Arc::new(crate::lsp::Lsp::new());
        crate::tools::code::register(&mut registry, lsp);
    }
    let (mut ctx, root, _owner) = crate::tools::test_support::context("refactor-bench");
    ctx.workspace = Workspace::new(workspace).map_err(|error| error.to_string())?;
    ctx.spill_root = root.join("spill");

    let system = super::messages::system_prompt(&config, &registry, &[], None);
    let mut messages =
        super::initial_messages(&system, vec![json!({"role": "user", "content": prompt})]);

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| error.to_string())?;
    let url = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));

    let started = Instant::now();
    let mut steps = Vec::new();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut final_text = String::new();
    let mut error = None;
    let mut finished = false;

    for step in 0..max_steps {
        let body = json!({
            "model": config.model,
            "messages": messages,
            "tools": registry.schemas(),
            "temperature": 0,
        });
        let response = client
            .post(&url)
            .bearer_auth(&config.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|error| format!("request {step}: {error}"))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| format!("body {step}: {error}"))?;
        if !status.is_success() {
            error = Some(format!("HTTP {status}: {text}"));
            break;
        }
        let value: Value = serde_json::from_str(&text)
            .map_err(|e| format!("decode {step}: {e}: {}", &text[..text.len().min(300)]))?;
        if let Some(usage) = value.get("usage") {
            prompt_tokens += usage["prompt_tokens"].as_u64().unwrap_or(0);
            completion_tokens += usage["completion_tokens"].as_u64().unwrap_or(0);
        }
        let Some(message) = value["choices"].get(0).map(|choice| &choice["message"]) else {
            error = Some(format!("no choices: {text}"));
            break;
        };
        let content = message["content"].as_str().unwrap_or_default().to_string();
        let calls = message["tool_calls"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        messages.push(json!({
            "role": "assistant",
            "content": content,
            "tool_calls": calls,
        }));
        if calls.is_empty() {
            final_text = content;
            finished = true;
            break;
        }
        for call in calls {
            let id = call["id"].as_str().unwrap_or_default().to_string();
            let name = call["function"]["name"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let raw = call["function"]["arguments"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let args: Result<Value, String> = if raw.trim().is_empty() {
                Ok(json!({}))
            } else {
                serde_json::from_str(&raw).map_err(|e| format!("Invalid tool arguments: {e}"))
            };
            let call_started = Instant::now();
            let output = match &args {
                Ok(args) => {
                    registry
                        .execute(&ctx, &Allow, &name, &id, args.clone())
                        .await
                }
                Err(message) => crate::tools::ToolOutcome::failure(message.clone()),
            };
            steps.push(json!({
                "step": step,
                "tool": name,
                "args": raw,
                "ok": output.ok,
                "ms": call_started.elapsed().as_millis() as u64,
                "outputChars": output.output.chars().count(),
                "outputHead": output.output.chars().take(600).collect::<String>(),
            }));
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": output.output,
            }));
        }
    }

    let step_limit = !finished && error.is_none();
    std::fs::remove_dir_all(&root).ok();

    Ok(json!({
        "workspace": workspace,
        "model": config.model,
        "durationMs": started.elapsed().as_millis() as u64,
        "steps": steps,
        "final": final_text,
        "usage": {
            "prompt": prompt_tokens,
            "completion": completion_tokens,
            "total": prompt_tokens + completion_tokens,
        },
        "error": error,
        "stepLimitReached": step_limit,
    }))
}
