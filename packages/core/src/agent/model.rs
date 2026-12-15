//! One streamed chat-completion request and provider error classification.
//!
//! The coordinator owns history and retry decisions; this module turns an HTTP
//! response into emitted deltas plus accumulated content, reasoning, and tool
//! calls, and keeps provider error text classifiable as a context overflow.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};

mod sse;

use super::ToolCall;
use crate::AppConfig;
use crate::chat::RunContext;
use crate::tools::{Cancel, ToolRegistry, cap};
use sse::apply_sse_line;

/// Token accounting reported by the provider for one model request.
///
/// Cache counters are kept exactly as reported. They are telemetry, not a
/// pricing input: a provider may report hit + miss differently from the prompt
/// total, and normalizing here would hide that.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage {
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub cache_hit_tokens: usize,
    pub cache_miss_tokens: usize,
}

#[derive(Debug, Default)]
struct StreamDelta {
    content: Option<String>,
    reasoning: Option<String>,
    /// Provider-reported token usage, when a chunk carries it.
    usage: Option<Usage>,
    /// Terminal marker or provider finish reason, when this chunk carries one.
    done: bool,
    finish_reason: Option<String>,
}

/// A failed model request. The status and body are kept separate so the run
/// loop can tell a context-window rejection from a missing key or a transient
/// network failure and recover only from the former.
#[derive(Debug)]
pub(super) struct RequestError {
    status: Option<reqwest::StatusCode>,
    body: String,
    /// Set when repeating the request can plausibly succeed.
    retryable: bool,
    /// Provider-requested delay before the next attempt.
    retry_after: Option<Duration>,
    /// Set when a retry must first drop reasoning already shown to the user.
    discard_partial: bool,
}

impl RequestError {
    fn response(status: reqwest::StatusCode, body: String) -> Self {
        Self {
            status: Some(status),
            body,
            retryable: false,
            retry_after: None,
            discard_partial: false,
        }
    }

    fn response_retry(
        status: reqwest::StatusCode,
        body: String,
        retry_after: Option<Duration>,
    ) -> Self {
        Self {
            status: Some(status),
            body,
            retryable: true,
            retry_after,
            discard_partial: false,
        }
    }

    fn stream(body: String) -> Self {
        Self {
            status: None,
            body,
            retryable: false,
            retry_after: None,
            discard_partial: false,
        }
    }

    /// A stream that died before any assistant text arrived. Retrying cannot
    /// duplicate an answer; reasoning already shown is dropped first.
    fn stream_retry(body: String, discard_partial: bool) -> Self {
        Self {
            status: None,
            body,
            retryable: true,
            retry_after: None,
            discard_partial,
        }
    }

    fn transport(body: String) -> Self {
        Self {
            status: None,
            body,
            retryable: true,
            retry_after: None,
            discard_partial: false,
        }
    }

    pub(super) fn is_thought_signature_rejection(&self) -> bool {
        self.body.contains("thought_signature")
    }

    /// Whether the run loop should send the same request again. Only failures
    /// before any streamed content are safe to repeat: replaying a partial
    /// reply would duplicate text the user already saw.
    pub(super) fn is_transient(&self) -> bool {
        self.retryable
    }

    /// Whether a retry must clear the reasoning this attempt streamed.
    pub(super) fn discards_partial(&self) -> bool {
        self.discard_partial
    }

    /// Honor `Retry-After` when present, otherwise back off exponentially.
    pub(super) fn retry_delay(&self, attempt: usize) -> Duration {
        let backoff = Duration::from_secs(1 << attempt.min(4));
        self.retry_after
            .map(|delay| delay.min(Duration::from_secs(30)))
            .unwrap_or(backoff)
    }

    pub(super) fn is_context_overflow(&self) -> bool {
        // Auth and quota failures are not fixed by shrinking the prompt.
        if self
            .status
            .is_some_and(|status| matches!(status.as_u16(), 401..=403))
        {
            return false;
        }
        // Rate limits often mention tokens without saying anything about the
        // prompt size; compacting for them would only add another request.
        if self.status.is_some_and(|status| status.as_u16() == 429) {
            return self.body.to_ascii_lowercase().contains("context")
                && is_context_overflow(&self.body);
        }
        is_context_overflow(&self.body)
    }
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(status) => write!(formatter, "Model request failed ({status}): {}", self.body),
            None => formatter.write_str(&self.body),
        }
    }
}

impl std::error::Error for RequestError {}

/// Provider text that means the prompt itself was too large. Providers word
/// this differently, so require either an explicit context phrase with an
/// exceed verb, or wording that directly names the model context bound. A miss
/// is safe: the run reports the original provider error instead of compacting.
pub(crate) fn is_context_overflow(body: &str) -> bool {
    let text = body.to_ascii_lowercase();
    if [
        "rate limit",
        "too many requests",
        "per minute",
        "quota exceeded",
        "insufficient balance",
    ]
    .iter()
    .any(|pattern| text.contains(pattern))
    {
        return false;
    }

    // Provider codes and prose use different separators; normalize both so
    // `context_length_exceeded` and `context-window-overflowed` read the same.
    let normalized: String = text
        .chars()
        .map(|character| match character {
            '_' | '-' => ' ',
            other => other,
        })
        .collect();
    let mentions_context = normalized.contains("context");
    let exceeds = normalized.contains("exceed")
        || normalized.contains("overflow")
        || normalized.contains("too long")
        || normalized.contains("too large")
        || normalized.contains("larger than");

    // Structured errors such as `context_length_exceeded`, plus prose that
    // names which context bound was crossed.
    if (normalized.contains("context length")
        || normalized.contains("context window")
        || normalized.contains("context limit")
        || normalized.contains("maximum context")
        || normalized.contains("max context"))
        && exceeds
    {
        return true;
    }

    // "This model's maximum context length is 128000 tokens" names the bound
    // itself and does not need an exceed verb.
    if normalized.contains("maximum context length")
        || normalized.contains("maximum context window")
        || normalized.contains("maximum allowed context")
        || normalized.contains("maximum supported context")
        || normalized.contains("max context length")
        || normalized.contains("max context window")
        || normalized.contains("max allowed context")
        || normalized.contains("max supported context")
    {
        return true;
    }

    // Request-size wording tied directly to model context.
    if (normalized.contains("too long") || normalized.contains("too large"))
        && mentions_context
        && (normalized.contains("request")
            || normalized.contains("prompt")
            || normalized.contains("input")
            || normalized.contains("message"))
    {
        return true;
    }
    if mentions_context
        && exceeds
        && (normalized.contains("input")
            || normalized.contains("prompt")
            || normalized.contains("request")
            || normalized.contains("message"))
    {
        return true;
    }

    // Anthropic says the prompt is too long without naming the context bound.
    if normalized.contains("prompt is too long")
        || normalized.contains("prompt too long")
        || normalized.contains("input is too long")
        || normalized.contains("input too long")
    {
        return true;
    }

    // vLLM, Ollama, and Mistral wording.
    if normalized.contains("maximum sequence length")
        || normalized.contains("max seq len")
        || (normalized.contains("maximum number of tokens")
            && (mentions_context || normalized.contains("input") || normalized.contains("prompt")))
        || normalized.contains("max input tokens")
        || normalized.contains("too many tokens")
        || normalized.contains("too many total tokens")
        || (normalized.contains("input length")
            && (normalized.contains("exceed") || normalized.contains("larger than")))
    {
        return true;
    }

    text.contains("上下文长度") || text.contains("上下文窗口")
}

/// Statuses where the same request may succeed after a short wait. A 4xx
/// other than a timeout or rate limit describes the request itself and will
/// fail the same way on every attempt.
pub(crate) fn is_transient_status(status: reqwest::StatusCode) -> bool {
    status.as_u16() == 408 || status.as_u16() == 429 || status.is_server_error()
}

/// `Retry-After` in delta-seconds form. HTTP-date values are ignored; the
/// exponential fallback is still a safe delay.
pub(crate) fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let seconds = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

/// Explain a body read failure. reqwest's `Display` is only the error kind, so
/// a read timeout and a reset peer both read "error decoding response body".
fn stream_failure_message(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        format!(
            "Stream interrupted: no data for {}s.",
            crate::shared::http::STREAM_IDLE_TIMEOUT.as_secs()
        )
    } else {
        format!(
            "Stream interrupted: connection lost ({}).",
            deepest_source(error)
        )
    }
}

fn deepest_source(error: &(dyn std::error::Error + 'static)) -> String {
    let mut source = error.source();
    let mut detail = error.to_string();
    while let Some(inner) = source {
        detail = inner.to_string();
        source = inner.source();
    }
    detail
}

pub(super) async fn stream_step(
    ctx: &RunContext,
    client: &reqwest::Client,
    config: &AppConfig,
    tools: &ToolRegistry,
    messages: &[Value],
    cancel: &Cancel,
) -> Result<(String, String, Vec<ToolCall>, Option<Usage>), RequestError> {
    let url = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
    let body = json!({
        "model": config.model,
        "messages": crate::shared::context::request_messages(messages),
        "tools": tools.schemas(),
        "stream": true,
        "max_tokens": crate::shared::context::output_reserve(config.context_window),
        // Ask OpenAI-compatible servers to close the stream with a usage chunk.
        "stream_options": { "include_usage": true },
    });

    let request_started = std::time::Instant::now();
    ctx.begin_model_step();
    let mut request = client.post(&url).json(&body);
    if !config.api_key.is_empty() {
        request = request.bearer_auth(&config.api_key);
    }
    let response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(RequestError::stream("Stopped.".into())),
        response = request.send() => response.map_err(|err| {
            RequestError::transport(format!("Could not reach {}: {err}", config.base_url))
        })?,
    };

    if !response.status().is_success() {
        let status = response.status();
        let retry_after = retry_after(response.headers());
        let detail = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RequestError::stream("Stopped.".into())),
            detail = response.text() => detail.unwrap_or_default(),
        };
        let detail = cap(detail, 2_000);
        if is_transient_status(status) {
            return Err(RequestError::response_retry(status, detail, retry_after));
        }
        return Err(RequestError::response(status, detail));
    }
    crate::shared::log::key(format_args!(
        "[oaklet] model request headers in {} ms ({} messages)",
        request_started.elapsed().as_millis(),
        messages.len()
    ));

    let mut stream = response.bytes_stream();
    let mut first_text: Option<u128> = None;
    let mut text_lines = 0usize;
    let mut buffer: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut calls: BTreeMap<usize, ToolCall> = BTreeMap::new();
    let mut usage: Option<Usage> = None;
    let mut saw_done = false;
    let mut finish_reason: Option<String> = None;

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(RequestError::stream("Stopped.".into()));
            }
            item = stream.next() => {
                let Some(chunk) = item else { break };
                let chunk = chunk.map_err(|err| {
                    let message = stream_failure_message(&err);
                    crate::shared::log::key(format_args!(
                        "[oaklet] model stream interrupted after {} text lines ({} content bytes, \
                         {} reasoning bytes, {} tool calls, timeout {}): {err:?}",
                        text_lines,
                        content.len(),
                        reasoning.len(),
                        calls.len(),
                        err.is_timeout()
                    ));
                    // The user has seen text, so replaying would duplicate it.
                    if content.is_empty() {
                        RequestError::stream_retry(message, !reasoning.is_empty())
                    } else {
                        RequestError::stream(message)
                    }
                })?;
                buffer.extend_from_slice(&chunk);

                while let Some(pos) = buffer.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = buffer.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line);
                    let mut delta = apply_sse_line(&line, &mut content, &mut reasoning, &mut calls)
                        .map_err(RequestError::stream)?;
                    if let Some(reported) = delta.usage {
                        usage = Some(reported);
                    }
                    saw_done |= delta.done;
                    if let Some(reason) = delta.finish_reason.take() {
                        finish_reason = Some(reason);
                    }
                    if delta.content.is_some() || delta.reasoning.is_some() {
                        text_lines += 1;
                        first_text.get_or_insert_with(|| request_started.elapsed().as_millis());
                    }
                    emit_stream_delta(ctx, delta);
                }
            }
        }
    }

    if !buffer.is_empty() {
        let line = String::from_utf8_lossy(&buffer);
        let mut delta = apply_sse_line(&line, &mut content, &mut reasoning, &mut calls)
            .map_err(RequestError::stream)?;
        if let Some(reported) = delta.usage {
            usage = Some(reported);
        }
        saw_done |= delta.done;
        if let Some(reason) = delta.finish_reason.take() {
            finish_reason = Some(reason);
        }
        emit_stream_delta(ctx, delta);
    }

    crate::shared::log::key(format_args!(
        "[oaklet] model stream {} lines, first text at {}, {} ms total",
        text_lines,
        first_text
            .map(|ms| format!("{ms} ms"))
            .unwrap_or_else(|| "none".into()),
        request_started.elapsed().as_millis()
    ));

    if let Some(message) = stream_end_error(saw_done, finish_reason.as_deref()) {
        // A clean EOF without `[DONE]` is the same truncation as a body error,
        // so give it the same restart rules.
        let truncated = !saw_done && finish_reason.is_none();
        crate::shared::log::key(format_args!(
            "[oaklet] model stream ended early: {message} ({} text lines, {} content bytes, \
             {} reasoning bytes, {} tool calls)",
            text_lines,
            content.len(),
            reasoning.len(),
            calls.len()
        ));
        if truncated && content.is_empty() {
            return Err(RequestError::stream_retry(
                message.into(),
                !reasoning.is_empty(),
            ));
        }
        return Err(RequestError::stream(message.into()));
    }

    let mut calls: Vec<ToolCall> = calls.into_values().collect();
    assign_call_ids(&mut calls, &ctx.state().next_id());
    Ok((content, reasoning, calls, usage))
}

fn assign_call_ids(calls: &mut [ToolCall], response_id: &str) {
    // Providers may omit or reuse IDs; storage and replay need unique identities.
    for (index, call) in calls.iter_mut().enumerate() {
        call.id = format!("call_{response_id}_{index}");
    }
}

fn stream_end_error(saw_done: bool, finish_reason: Option<&str>) -> Option<&'static str> {
    if finish_reason == Some("length") {
        Some("The model reached its output limit before finishing.")
    } else if !saw_done && finish_reason.is_none() {
        Some("The model stream ended before completion.")
    } else {
        None
    }
}

fn emit_stream_delta(ctx: &RunContext, delta: StreamDelta) {
    if let Some(text) = delta.reasoning {
        ctx.reasoning(&text);
    }
    if let Some(text) = delta.content {
        ctx.delta(&text);
    }
}

#[cfg(test)]
mod tests;
