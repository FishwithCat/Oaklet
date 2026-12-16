//! Replay the conversation prefix for cacheable, cancellable summary requests.

use serde_json::{Value, json};
use std::time::Duration;

use crate::AppConfig;
use crate::shared::context::estimate_text;
use crate::tools::{Cancel, ToolRegistry, cap};

const SUMMARY_TIMEOUT: Duration = Duration::from_secs(240);

pub(super) fn window(config: &AppConfig) -> Result<usize, String> {
    if config.summary_model.trim().is_empty() || config.summary_model.trim() == config.model {
        Ok(config.context_window)
    } else {
        config.summary_context_window.filter(|window| *window >= 8192)
            .ok_or_else(|| "Set the context window for the summary model before compacting. History was preserved.".into())
    }
}

fn output_limit(window: usize) -> usize {
    (window / 8).clamp(512, 4_096)
}

const COMPACTION_INSTRUCTION: &str = "\
Condense the conversation above into a checkpoint that the same coding agent will read to continue \
the task. Preserve the facts needed to keep working; drop greetings, repetition, and raw tool \
output that no longer matters.

Return Markdown only, at most 800 words, using these sections. Omit a section only when it is empty.

## Goal
What the user asked for, in their own terms, including constraints and acceptance criteria.

## Completed
Work that is finished and verified. Say how it was verified.

## Current state
What is true right now: files changed, commands run, tests passing or failing.

## Key files and paths
Exact paths, function names, symbols, and line numbers that matter.

## Errors and fixes
Exact error text, what caused it, and what fixed it (or that it is still open).

## Decisions and constraints
Choices already made that must not be revisited, plus user preferences.

## Remaining work
Concrete next actions, in order.

## Next step
The single next action the agent should take.

Rules:
- Quote exact paths, identifiers, commands, and error strings.
- Never invent work that did not happen; mark uncertain items as uncertain.
- Keep the language of the original conversation for quoted requirements.
- Do not include tool-call syntax, JSON, or thinking out loud, and do not call any tool.";

pub(super) fn prefix_fits(
    messages: &[Value],
    cut: usize,
    config: &AppConfig,
    tools: Option<&ToolRegistry>,
) -> Result<bool, String> {
    let capacity = window(config)?;
    let schemas = tools
        .map(|tools| tools.schemas())
        .unwrap_or_else(|| json!([]));
    Ok(
        crate::shared::context::request_tokens(&summary_messages(&messages[..cut]), &schemas)
            + output_limit(capacity)
            <= capacity,
    )
}

pub(super) fn summary_body(
    config: &AppConfig,
    prefix: &[Value],
    tools: Option<&ToolRegistry>,
) -> Result<Value, String> {
    let mut body = json!({
        "model": summary_model(config),
        "messages": summary_messages(prefix),
        "stream": false,
        "max_tokens": output_limit(window(config)?),
    });
    if reqwest::Url::parse(config.base_url.trim())
        .is_ok_and(|url| crate::shared::http::is_deepseek(&url))
    {
        // Unlike a chat turn, a checkpoint is plain text with nothing to think
        // through. Without this, a reasoning model can spend the whole output
        // budget before writing the summary and finish with `length`.
        body["thinking"] = json!({"type": "disabled"});
    }
    if let Some(tools) = tools.filter(|tools| !tools.schemas().as_array().is_none_or(Vec::is_empty))
    {
        body["tools"] = tools.schemas();
        body["tool_choice"] = json!("none");
    }
    Ok(body)
}

pub(super) async fn summarize(
    client: &reqwest::Client,
    config: &AppConfig,
    prefix: &[Value],
    tools: Option<&ToolRegistry>,
    cancel: &Cancel,
) -> Result<String, String> {
    let output_limit = output_limit(window(config)?);
    let mut body = summary_body(config, prefix, tools)?;

    let (mut status, mut payload) = post_summary(client, config, &body, cancel).await?;
    if !status.is_success() && body.get("tools").is_some() && tool_params_rejected(status, &payload)
    {
        // Some OpenAI-compatible providers reject `tool_choice` on auxiliary
        // calls. Dropping `tools` still keeps the message prefix cacheable and
        // only gives up the schema segment.
        if let Some(body) = body.as_object_mut() {
            body.remove("tools");
            body.remove("tool_choice");
        }
        (status, payload) = post_summary(client, config, &body, cancel).await?;
    }

    if !status.is_success() {
        return Err(format!(
            "Summary request failed ({status}): {}",
            cap(payload, 2_000)
        ));
    }

    let value: Value = serde_json::from_str(&payload)
        .map_err(|err| format!("Malformed summary response: {err}"))?;
    let reason = value
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str);
    if !matches!(reason, Some("stop" | "end_turn" | "stop_sequence")) {
        return Err(format!(
            "The summary did not finish ({}); history was preserved.",
            reason.unwrap_or("missing finish reason")
        ));
    }
    let summary = value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if summary.is_empty() {
        return Err("The model returned an empty summary.".into());
    }
    if estimate_text(&summary) > output_limit {
        return Err("The model summary exceeded its token budget.".into());
    }
    if cancel.is_cancelled() {
        return Err("Stopped.".into());
    }
    Ok(summary)
}

/// Preserve replay content, including images; only provider envelope merging
/// and the final directive may differ from the original prefix.
fn summary_messages(prefix: &[Value]) -> Vec<Value> {
    let mut messages: Vec<Value> = crate::shared::context::request_messages(prefix)
        .into_iter()
        .filter(|message| {
            !(message["role"] == "system"
                && message
                    .get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.trim().is_empty()))
        })
        .collect();
    messages.push(json!({ "role": "user", "content": COMPACTION_INSTRUCTION }));
    crate::shared::context::request_messages(&messages)
}

/// Empty means the main model, which lets the summary request reuse that
/// model's warm prefix cache.
fn summary_model(config: &AppConfig) -> &str {
    let configured = config.summary_model.trim();
    if configured.is_empty() {
        &config.model
    } else {
        configured
    }
}

async fn post_summary(
    client: &reqwest::Client,
    config: &AppConfig,
    body: &Value,
    cancel: &Cancel,
) -> Result<(reqwest::StatusCode, String), String> {
    let url = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
    let mut request = client.post(&url).json(body).timeout(SUMMARY_TIMEOUT);
    if !config.api_key.is_empty() {
        request = request.bearer_auth(&config.api_key);
    }

    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("Stopped.".into()),
        result = async {
            let response = request.send().await
                .map_err(|err| format!("Could not reach {}: {err}", config.base_url))?;
            let status = response.status();
            let payload = response.text().await
                .map_err(|err| format!("Could not read summary response: {err}"))?;
            Ok((status, payload))
        } => result,
    }
}

fn tool_params_rejected(status: reqwest::StatusCode, detail: &str) -> bool {
    matches!(status.as_u16(), 400 | 422) && detail.to_ascii_lowercase().contains("tool")
}
