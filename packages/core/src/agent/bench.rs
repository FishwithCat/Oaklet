//! Ignored refactor-baseline probe.
//!
//! The host owns model requests and the trace. The offline container owns
//! the production tool registry, workspace, and all child processes.

use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdout, Command};

use crate::AppConfig;
use crate::tools::{ApprovalDecision, ApprovalRequest, Approver, ToolRegistry, Workspace};

const FRAME: &[u8] = b"OAKLET_BENCH ";
const MAX_FRAME: u64 = 8 * 1024 * 1024;
const WORKSPACE: &str = "/workspace";

struct Allow;

impl Approver for Allow {
    fn approve<'a>(&'a self, _request: ApprovalRequest) -> BoxFuture<'a, ApprovalDecision> {
        Box::pin(async { ApprovalDecision::Allow })
    }
}

#[tokio::test]
#[ignore = "tool worker for the offline benchmark container"]
async fn refactor_worker() {
    let mut registry = ToolRegistry::new();
    if std::env::var_os("OAKLET_BENCH_LSP").is_some() {
        crate::tools::code::register(&mut registry, std::sync::Arc::new(crate::lsp::Lsp::new()));
        assert!(
            registry.get("code_rename").is_some(),
            "no language server installed"
        );
    }
    let (mut ctx, _root, _owner) = crate::tools::test_support::context("refactor-bench");
    ctx.workspace = Workspace::new(".").unwrap();
    let config = AppConfig {
        workspace: ctx.workspace.root().to_string_lossy().into_owned(),
        ..AppConfig::default()
    };
    let system = super::messages::system_prompt(&config, &registry, &[], None);
    write_frame(&json!({"system": system.render(), "tools": registry.schemas()}));

    let mut input = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = input.next_line().await.unwrap() {
        let request: Value = serde_json::from_str(&line).unwrap();
        if request["stop"] == true {
            break;
        }
        let outcome = registry
            .execute(
                &ctx,
                &Allow,
                request["name"].as_str().unwrap(),
                request["id"].as_str().unwrap(),
                request["args"].clone(),
            )
            .await;
        write_frame(&json!({"ok": outcome.ok, "output": outcome.output}));
    }
}

fn write_frame(value: &Value) {
    let mut output = std::io::stdout().lock();
    output.write_all(FRAME).unwrap();
    serde_json::to_writer(&mut output, value).unwrap();
    output.write_all(b"\n").unwrap();
    output.flush().unwrap();
}

async fn read_frame(output: &mut BufReader<ChildStdout>) -> Result<Value, String> {
    // libtest may write a banner before the first protocol frame.
    for _ in 0..16 {
        let mut line = Vec::new();
        let length = output
            .take(MAX_FRAME)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|error| error.to_string())?;
        if length == 0 {
            return Err("benchmark worker closed its output".into());
        }
        if line.last() != Some(&b'\n') {
            return Err("incomplete or oversized benchmark worker frame".into());
        }
        if let Some(payload) = line.strip_prefix(FRAME) {
            return serde_json::from_slice(payload).map_err(|error| error.to_string());
        }
    }
    Err("benchmark worker did not send a protocol frame".into())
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
    let container = spec["container"].as_str().ok_or("container")?;
    let prompt = spec["prompt"].as_str().ok_or("prompt")?;
    let max_steps = spec["maxSteps"].as_u64().unwrap_or(40) as usize;
    let api_key = std::env::var("OAKLET_BENCH_API_KEY").map_err(|_| "apiKey")?;
    let base_url = spec["baseUrl"].as_str().ok_or("baseUrl")?;
    let model = spec["model"].as_str().ok_or("model")?;

    let mut worker = Command::new("docker")
        .args(["start", "--attach", "--interactive", container])
        .env_remove("OAKLET_BENCH_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("could not attach to benchmark worker: {error}"))?;
    let mut input = worker.stdin.take().unwrap();
    let mut output = BufReader::new(worker.stdout.take().unwrap());
    let ready = read_frame(&mut output).await?;
    let system = ready["system"].as_str().ok_or("worker system prompt")?;
    let tools = ready["tools"].as_array().ok_or("worker tool schemas")?;
    let mut messages = vec![
        json!({"role": "system", "content": system}),
        json!({"role": "user", "content": prompt}),
    ];

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|error| error.to_string())?;
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));

    let started = Instant::now();
    let mut steps = Vec::new();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut final_text = String::new();
    let mut error = None;
    let mut finished = false;

    for step in 0..max_steps {
        let body = json!({
            "model": model,
            "messages": messages,
            "tools": tools,
            "temperature": 0,
        });
        let response = client
            .post(&url)
            .bearer_auth(&api_key)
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
        let value: Value =
            serde_json::from_str(&text).map_err(|error| format!("decode {step}: {error}"))?;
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
            let (ok, tool_output) = match args {
                Ok(args) => {
                    let request = json!({"name": name, "id": id, "args": args});
                    input
                        .write_all(format!("{request}\n").as_bytes())
                        .await
                        .map_err(|error| error.to_string())?;
                    let response = read_frame(&mut output).await?;
                    (
                        response["ok"].as_bool().ok_or("worker tool status")?,
                        response["output"]
                            .as_str()
                            .ok_or("worker tool output")?
                            .to_string(),
                    )
                }
                Err(message) => (false, message),
            };
            steps.push(json!({
                "step": step,
                "tool": name,
                "args": raw,
                "ok": ok,
                "ms": call_started.elapsed().as_millis() as u64,
                "outputChars": tool_output.chars().count(),
                "outputHead": tool_output.chars().take(600).collect::<String>(),
            }));
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": tool_output,
            }));
        }
    }

    let step_limit = !finished && error.is_none();
    input
        .write_all(b"{\"stop\":true}\n")
        .await
        .map_err(|error| error.to_string())?;
    drop(input);
    tokio::io::copy(&mut output, &mut tokio::io::sink())
        .await
        .map_err(|error| error.to_string())?;
    if !worker
        .wait()
        .await
        .map_err(|error| error.to_string())?
        .success()
    {
        return Err("benchmark worker exited unsuccessfully".into());
    }

    Ok(json!({
        "workspace": WORKSPACE,
        "model": model,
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
