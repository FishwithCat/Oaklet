//! One streamed chat-completion request and provider error classification.
//!
//! The coordinator owns history and retry decisions; this module turns an HTTP
//! response into emitted deltas plus accumulated content, reasoning, and tool
//! calls, and keeps provider error text classifiable as a context overflow.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};

use super::ToolCall;
use crate::AppConfig;
use crate::chat::RunContext;
use crate::tools::{Cancel, ToolRegistry, cap};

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
fn is_context_overflow(body: &str) -> bool {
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
fn is_transient_status(status: reqwest::StatusCode) -> bool {
    status.as_u16() == 408 || status.as_u16() == 429 || status.is_server_error()
}

/// `Retry-After` in delta-seconds form. HTTP-date values are ignored; the
/// exponential fallback is still a safe delay.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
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

fn apply_sse_line(
    line: &str,
    content: &mut String,
    reasoning: &mut String,
    calls: &mut BTreeMap<usize, ToolCall>,
) -> Result<StreamDelta, String> {
    let Some(data) = line.trim_end().strip_prefix("data:") else {
        return Ok(StreamDelta::default());
    };
    let data = data.trim();
    if data.is_empty() {
        return Ok(StreamDelta::default());
    }
    if data == "[DONE]" {
        return Ok(StreamDelta {
            done: true,
            ..StreamDelta::default()
        });
    }

    let value: Value =
        serde_json::from_str(data).map_err(|err| format!("Malformed stream chunk: {err}"))?;
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| error.to_string());
        // Some providers put the useful classification in `code` and leave the
        // message generic, so keep it in the body the overflow matcher sees.
        let body = match error
            .get("code")
            .or_else(|| error.get("type"))
            .and_then(Value::as_str)
        {
            Some(code) if !message.contains(code) => format!("{message} ({code})"),
            _ => message,
        };
        return Err(format!("Model error: {body}"));
    }

    let mut emitted = StreamDelta::default();
    if let Some(reason) = value
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str)
        .filter(|reason| !reason.is_empty())
    {
        emitted.finish_reason = Some(reason.to_string());
    }
    if let Some(usage) = parse_usage(&value) {
        emitted.usage = Some(usage);
    }

    let Some(delta) = value.pointer("/choices/0/delta") else {
        return Ok(emitted);
    };

    if let Some(text) = delta.get("content").and_then(Value::as_str)
        && !text.is_empty()
    {
        content.push_str(text);
        emitted.content = Some(text.to_string());
    }

    // DeepSeek-compatible chat completions stream reasoning under
    // `reasoning_content`.
    if let Some(text) = delta.get("reasoning_content").and_then(Value::as_str)
        && !text.is_empty()
    {
        reasoning.push_str(text);
        emitted.reasoning = Some(text.to_string());
    }

    if let Some(items) = delta.get("tool_calls").and_then(Value::as_array) {
        for item in items {
            let call = calls.entry(tool_call_index(item, calls)).or_default();
            if let Some(id) = item.get("id").and_then(Value::as_str)
                && !id.is_empty()
            {
                call.id = id.to_string();
            }
            if let Some(name) = item.pointer("/function/name").and_then(Value::as_str)
                && !name.is_empty()
            {
                call.name.push_str(name);
            }
            if let Some(args) = item.pointer("/function/arguments").and_then(Value::as_str) {
                call.arguments.push_str(args);
            }
            if let Some(extra) = item.get("extra_content").filter(|extra| !extra.is_null()) {
                call.extra_content = Some(extra.clone());
            }
        }
    }

    Ok(emitted)
}

fn tool_call_index(item: &Value, calls: &BTreeMap<usize, ToolCall>) -> usize {
    if let Some(index) = item.get("index").and_then(Value::as_u64) {
        return index as usize;
    }
    let Some(id) = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return calls.keys().next_back().copied().unwrap_or(0);
    };
    calls
        .iter()
        .find(|(_, call)| call.id == id)
        .map(|(index, _)| *index)
        .unwrap_or_else(|| calls.keys().next_back().map_or(0, |last| last + 1))
}

/// Read the provider's usage object. OpenAI-compatible servers put it in the
/// final chunk; DeepSeek adds cache counters, OpenAI nests the cached count,
/// and Anthropic-style gateways use `cache_read_input_tokens`.
fn parse_usage(value: &Value) -> Option<Usage> {
    let usage = value.get("usage")?;
    let prompt_tokens = usage.get("prompt_tokens").and_then(Value::as_u64)? as usize;
    let completion_tokens = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let deepseek_hit = usage.get("prompt_cache_hit_tokens").and_then(Value::as_u64);
    let deepseek_miss = usage
        .get("prompt_cache_miss_tokens")
        .and_then(Value::as_u64);
    let openai_hit = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64);
    let anthropic_hit = usage.get("cache_read_input_tokens").and_then(Value::as_u64);
    let cache_hit_tokens = deepseek_hit.or(openai_hit).or(anthropic_hit).unwrap_or(0) as usize;
    // With no explicit miss count, whatever the prompt did not hit was missed.
    let cache_miss_tokens = deepseek_miss
        .map(|tokens| tokens as usize)
        .unwrap_or_else(|| prompt_tokens.saturating_sub(cache_hit_tokens));
    Some(Usage {
        prompt_tokens,
        completion_tokens,
        cache_hit_tokens,
        cache_miss_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_repeated_provider_ids_are_unique_in_history_and_results() {
        let mut calls = vec![
            ToolCall::default(),
            ToolCall {
                id: "repeated".into(),
                name: "read_file".into(),
                arguments: "{}".into(),
                ..ToolCall::default()
            },
            ToolCall {
                id: "repeated".into(),
                ..ToolCall::default()
            },
        ];
        assign_call_ids(&mut calls, "response-1");
        let mut later = vec![ToolCall {
            id: "repeated".into(),
            ..ToolCall::default()
        }];
        assign_call_ids(&mut later, "response-2");
        let ids: std::collections::HashSet<_> =
            calls.iter().chain(&later).map(|call| &call.id).collect();
        assert_eq!(ids.len(), 4);
        let assistant = super::super::messages::assistant_message("", "", &calls);
        for (index, call) in calls.iter().enumerate() {
            let result = super::super::messages::tool_message(&call.id, "output".into());
            assert_eq!(assistant["tool_calls"][index]["id"], result["tool_call_id"]);
        }
        assert_eq!(calls[1].name, "read_file");
        assert_eq!(calls[1].arguments, "{}");
    }

    #[test]
    fn recognizes_context_window_rejections() {
        for body in [
            "This model's maximum context length is 8192 tokens.",
            "This model maximum context length is 128000 tokens",
            "maximum context exceeded",
            "context-window-overflowed",
            "prompt is too long: 210399 tokens > 200000 maximum",
            "input is too long for this model",
            "request too large for model context",
            "input exceeds the model context window limit",
            "Too many tokens",
            "The input token count exceeds the maximum number of tokens allowed",
            "context_length_exceeded",
            "上下文长度超出限制",
        ] {
            assert!(is_context_overflow(body), "{body}");
        }

        for body in [
            "Invalid API key",
            "Rate limit reached for requests",
            "Too many requests, retry after 10s",
            "Connection reset by peer",
            "invalid request: malformed tool arguments",
            "invalid input: temperature exceeds maximum allowed value",
            "input exceeds maximum allowed value",
            "context window size must be positive",
            "the model's maximum output tokens is 4096",
        ] {
            assert!(!is_context_overflow(body), "{body}");
        }
    }

    #[test]
    fn rate_limits_are_not_context_recoveries() {
        let error = RequestError::response(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            "too many tokens per minute".into(),
        );
        assert!(!error.is_context_overflow());

        let error = RequestError::response(
            reqwest::StatusCode::UNAUTHORIZED,
            "maximum context length".into(),
        );
        assert!(!error.is_context_overflow());

        let error = RequestError::response(
            reqwest::StatusCode::BAD_REQUEST,
            "maximum context length is 8192 tokens".into(),
        );
        assert!(error.is_context_overflow());
    }

    #[test]
    fn retries_only_transient_provider_failures() {
        for status in [
            reqwest::StatusCode::REQUEST_TIMEOUT,
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            reqwest::StatusCode::BAD_GATEWAY,
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
        ] {
            assert!(
                RequestError::response_retry(status, "later".into(), None).is_transient(),
                "{status}"
            );
        }
        for status in [
            reqwest::StatusCode::BAD_REQUEST,
            reqwest::StatusCode::UNAUTHORIZED,
            reqwest::StatusCode::NOT_FOUND,
        ] {
            assert!(!RequestError::response(status, "no".into()).is_transient());
        }
        assert!(RequestError::transport("offline".into()).is_transient());
        // A stream that broke after emitting content must not replay it.
        assert!(!RequestError::stream("interrupted".into()).is_transient());
        assert!(!RequestError::stream("interrupted".into()).discards_partial());
        // Nothing visible yet, or only reasoning: safe to restart.
        let fresh = RequestError::stream_retry("interrupted".into(), false);
        assert!(fresh.is_transient());
        assert!(!fresh.discards_partial());
        let reasoning_only = RequestError::stream_retry("interrupted".into(), true);
        assert!(reasoning_only.is_transient());
        assert!(reasoning_only.discards_partial());
    }

    #[test]
    fn retry_delay_honors_retry_after_and_backs_off() {
        let error = RequestError::response_retry(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            "slow down".into(),
            Some(Duration::from_secs(7)),
        );
        assert_eq!(error.retry_delay(0), Duration::from_secs(7));

        let error = RequestError::response_retry(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            "slow down".into(),
            Some(Duration::from_secs(600)),
        );
        assert_eq!(error.retry_delay(0), Duration::from_secs(30));

        let error = RequestError::transport("offline".into());
        assert_eq!(error.retry_delay(0), Duration::from_secs(1));
        assert_eq!(error.retry_delay(1), Duration::from_secs(2));
    }

    #[test]
    fn parses_delta_seconds_retry_after() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "12".parse().unwrap());
        assert_eq!(retry_after(&headers), Some(Duration::from_secs(12)));

        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::RETRY_AFTER,
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        assert_eq!(retry_after(&headers), None);
    }

    #[test]
    fn accumulates_content_reasoning_and_streamed_tool_calls() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        let delta = apply_sse_line(
            r#"data: {"choices":[{"delta":{"content":"Let me look."}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(delta.content.as_deref(), Some("Let me look."));
        assert_eq!(delta.reasoning, None);

        let delta = apply_sse_line(
            r#"data: {"choices":[{"delta":{"reasoning_content":"Check the path first.\n"}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(delta.reasoning.as_deref(), Some("Check the path first.\n"));

        apply_sse_line(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        apply_sse_line(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"src\"}"}}]}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();

        assert_eq!(content, "Let me look.");
        assert_eq!(reasoning, "Check the path first.\n");
        let calls: Vec<ToolCall> = calls.into_values().collect();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_a");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, r#"{"path":"src"}"#);
    }

    #[test]
    fn keeps_parallel_tool_calls_that_arrive_without_an_index() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        for chunk in [
            r#"data: {"choices":[{"delta":{"role":"assistant","tool_calls":[{"extra_content":{"google":{"thought_signature":"sig-a"}},"function":{"arguments":"{\"command\":\"ls\"}","name":"run_command"},"id":"call_a","type":"function"}]},"index":0}]}"#,
            r#"data: {"choices":[{"delta":{"role":"assistant","tool_calls":[{"function":{"arguments":"{\"path\":\"a\"}","name":"read_file"},"id":"call_b","type":"function"}]},"index":0}]}"#,
        ] {
            apply_sse_line(chunk, &mut content, &mut reasoning, &mut calls).unwrap();
        }

        let calls: Vec<ToolCall> = calls.into_values().collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "run_command");
        assert_eq!(calls[0].arguments, r#"{"command":"ls"}"#);
        assert_eq!(
            calls[0].extra_content.as_ref().unwrap()["google"]["thought_signature"],
            "sig-a"
        );
        assert_eq!(calls[1].name, "read_file");
        assert_eq!(calls[1].arguments, r#"{"path":"a"}"#);
        assert!(calls[1].extra_content.is_none());
    }

    #[test]
    fn replays_provider_signatures_attached_to_streamed_tool_calls() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        apply_sse_line(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"run_command","arguments":"{}"},"extra_content":{"google":{"thought_signature":"sig-a"}}}]}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        apply_sse_line(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","function":{"name":"read_file","arguments":"{}"}}]}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();

        let calls: Vec<ToolCall> = calls.into_values().collect();
        let assistant = super::super::messages::assistant_message("", "", &calls);
        let replayed = crate::shared::context::request_messages(&[assistant]);
        let tool_calls = replayed[0]["tool_calls"].as_array().unwrap();
        assert_eq!(
            tool_calls[0]["extra_content"]["google"]["thought_signature"],
            "sig-a"
        );
        assert_eq!(tool_calls[0]["function"]["name"], "run_command");
        assert!(tool_calls[1].get("extra_content").is_none());
    }

    #[test]
    fn recognizes_missing_thought_signature_rejections() {
        let error = RequestError::response(
            reqwest::StatusCode::BAD_REQUEST,
            r#"[{"error":{"code":400,"message":"Function call is missing a thought_signature in functionCall parts.","status":"INVALID_ARGUMENT"}}]"#
                .into(),
        );
        assert!(error.is_thought_signature_rejection());
        assert!(!error.is_context_overflow());

        let other = RequestError::response(
            reqwest::StatusCode::BAD_REQUEST,
            "invalid request: malformed tool arguments".into(),
        );
        assert!(!other.is_thought_signature_rejection());
    }

    #[test]
    fn ignores_comments_done_and_surfaces_model_errors() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();
        let delta =
            apply_sse_line(": keep-alive", &mut content, &mut reasoning, &mut calls).unwrap();
        assert!(delta.content.is_none() && delta.reasoning.is_none());
        let delta =
            apply_sse_line("data: [DONE]", &mut content, &mut reasoning, &mut calls).unwrap();
        assert!(delta.content.is_none() && delta.reasoning.is_none());
        assert!(delta.done);
        let delta = apply_sse_line(
            r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(delta.finish_reason.as_deref(), Some("stop"));
        assert!(!delta.done);
        assert!(
            apply_sse_line(
                r#"data: {"error":{"message":"bad key"}}"#,
                &mut content,
                &mut reasoning,
                &mut calls
            )
            .unwrap_err()
            .contains("bad key")
        );
        assert!(
            apply_sse_line(
                r#"data: {"error":{"message":"request failed","code":"context_length_exceeded"}}"#,
                &mut content,
                &mut reasoning,
                &mut calls
            )
            .unwrap_err()
            .contains("context_length_exceeded")
        );
    }

    #[test]
    fn reads_deepseek_usage_with_cache_counters() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        let delta = apply_sse_line(
            r#"data: {"choices":[],"usage":{"prompt_tokens":1234,"completion_tokens":56,"prompt_cache_hit_tokens":1000,"prompt_cache_miss_tokens":234}}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(
            delta.usage,
            Some(Usage {
                prompt_tokens: 1234,
                completion_tokens: 56,
                cache_hit_tokens: 1000,
                cache_miss_tokens: 234,
            })
        );
    }

    #[test]
    fn reads_openai_cached_tokens_and_derives_the_miss() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        let delta = apply_sse_line(
            r#"data: {"choices":[],"usage":{"prompt_tokens":1234,"completion_tokens":56,"prompt_tokens_details":{"cached_tokens":1000}}}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(
            delta.usage,
            Some(Usage {
                prompt_tokens: 1234,
                completion_tokens: 56,
                cache_hit_tokens: 1000,
                cache_miss_tokens: 234,
            })
        );
    }

    #[test]
    fn reads_anthropic_cache_read_tokens() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        let delta = apply_sse_line(
            r#"data: {"choices":[],"usage":{"prompt_tokens":900,"completion_tokens":12,"cache_read_input_tokens":512}}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(delta.usage.map(|usage| usage.cache_hit_tokens), Some(512));
        assert_eq!(delta.usage.map(|usage| usage.cache_miss_tokens), Some(388));
    }

    #[test]
    fn prompt_tokens_alone_count_as_cache_misses() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        let delta = apply_sse_line(
            r#"data: {"choices":[],"usage":{"prompt_tokens":1234,"completion_tokens":56}}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(
            delta.usage,
            Some(Usage {
                prompt_tokens: 1234,
                completion_tokens: 56,
                cache_hit_tokens: 0,
                cache_miss_tokens: 1234,
            })
        );

        let delta = apply_sse_line(
            r#"data: {"choices":[{"delta":{"content":"hi"}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        assert_eq!(delta.usage, None);
    }

    #[test]
    fn rejects_a_stream_without_a_terminal_marker() {
        assert!(stream_end_error(false, None).is_some());
        assert!(stream_end_error(false, Some("length")).is_some());
        assert!(stream_end_error(false, Some("stop")).is_none());
        assert!(stream_end_error(true, None).is_none());
        assert!(stream_end_error(true, Some("tool_calls")).is_none());
    }

    #[test]
    fn rejects_malformed_stream_json() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        let error = apply_sse_line("data: {not json", &mut content, &mut reasoning, &mut calls)
            .unwrap_err();
        assert!(error.contains("Malformed stream chunk"), "{error}");
        assert!(content.is_empty() && reasoning.is_empty() && calls.is_empty());
    }

    #[test]
    fn orders_multiple_tool_call_indices_and_appends_fragmented_names() {
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut calls = BTreeMap::new();

        apply_sse_line(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","function":{"name":"write_","arguments":"{\"pa"}},{"index":0,"id":"call_a","function":{"name":"read_file","arguments":"{}"}}]}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();
        apply_sse_line(
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"name":"file","arguments":"th\":\"src\"}"}}]}}]}"#,
            &mut content,
            &mut reasoning,
            &mut calls,
        )
        .unwrap();

        let calls: Vec<ToolCall> = calls.into_values().collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].id, "call_a");
        assert_eq!(calls[1].id, "call_b");
        assert_eq!(calls[1].name, "write_file");
        assert_eq!(calls[1].arguments, r#"{"path":"src"}"#);
    }

    fn sse_server(chunks: Vec<&'static str>) -> (String, std::thread::JoinHandle<()>) {
        sse_server_with(chunks, None)
    }

    /// A test provider that writes `chunks` and closes. A `content_length`
    /// larger than the bytes written simulates a connection cut mid-body.
    fn sse_server_with(
        chunks: Vec<&'static str>,
        content_length: Option<usize>,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut raw = Vec::new();
            let mut buffer = [0_u8; 4096];
            loop {
                let read = stream.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                raw.extend_from_slice(&buffer[..read]);
                if let Some(head) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&raw[..head]).to_ascii_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if raw.len() >= head + 4 + length {
                        break;
                    }
                }
            }
            match content_length {
                Some(length) => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {length}\r\n\r\n"
                ),
                None => write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
                ),
            }
            .unwrap();
            for chunk in chunks {
                stream.write_all(chunk.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
        });
        (format!("http://{address}"), server)
    }

    async fn truncated_stream(
        chunks: Vec<&'static str>,
    ) -> (
        RequestError,
        std::path::PathBuf,
        std::thread::JoinHandle<()>,
    ) {
        let (base_url, server) = sse_server_with(chunks, Some(4096));
        let config = AppConfig {
            base_url,
            model: "test-model".into(),
            ..AppConfig::default()
        };
        let (state, store, root) = crate::chat::test_support::state(config.clone());
        store.create_session("s", "/tmp", 1).unwrap();
        let started = store
            .begin_run(
                "s",
                "r",
                &crate::store::NewUserTurn {
                    message: json!({"role":"user","content":"hi"}),
                    display: None,
                    title: None,
                },
                2,
            )
            .unwrap();
        let ctx = RunContext::without_window(state, "s", "r", started);
        let (_handle, cancel) = crate::tools::CancelHandle::new();
        let client = reqwest::Client::new();
        let messages = vec![json!({"role":"user","content":"hi"})];
        let error = match stream_step(
            &ctx,
            &client,
            &config,
            &ToolRegistry::new(),
            &messages,
            &cancel,
        )
        .await
        {
            Ok(_) => panic!("a truncated response must fail"),
            Err(error) => error,
        };
        (error, root, server)
    }

    #[tokio::test]
    async fn stream_errors_before_content_are_retryable() {
        let (error, root, server) = truncated_stream(vec![
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"}}]}\n\n",
        ])
        .await;
        assert!(error.is_transient());
        assert!(error.discards_partial());
        assert!(error.to_string().starts_with("Stream interrupted:"));
        assert!(!error.to_string().contains("error decoding response body"));
        server.join().unwrap();
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn stream_errors_after_content_are_not_retryable() {
        let (error, root, server) = truncated_stream(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
        ])
        .await;
        assert!(!error.is_transient());
        assert!(!error.discards_partial());
        server.join().unwrap();
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn streams_a_reply_through_the_sse_reader() {
        let (base_url, server) = sse_server(vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"，世界\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        let config = AppConfig {
            base_url,
            model: "test-model".into(),
            ..AppConfig::default()
        };
        let (state, store, root) = crate::chat::test_support::state(config.clone());
        store.create_session("s", "/tmp", 1).unwrap();
        let started = store
            .begin_run(
                "s",
                "r",
                &crate::store::NewUserTurn {
                    message: json!({"role":"user","content":"hi"}),
                    display: None,
                    title: None,
                },
                2,
            )
            .unwrap();
        let ctx = RunContext::without_window(state, "s", "r", started);
        let (_handle, cancel) = crate::tools::CancelHandle::new();
        let client = reqwest::Client::new();
        let messages = vec![json!({"role":"user","content":"hi"})];

        let (content, reasoning, calls, usage) = stream_step(
            &ctx,
            &client,
            &config,
            &ToolRegistry::new(),
            &messages,
            &cancel,
        )
        .await
        .unwrap();

        assert_eq!(content, "你好，世界");
        assert!(reasoning.is_empty());
        assert!(calls.is_empty());
        assert!(usage.is_none());
        server.join().unwrap();
        std::fs::remove_dir_all(root).ok();
    }
}
