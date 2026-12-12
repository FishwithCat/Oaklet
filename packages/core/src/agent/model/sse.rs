use std::collections::BTreeMap;

use serde_json::Value;

use super::{StreamDelta, ToolCall, Usage};

pub(super) fn apply_sse_line(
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
