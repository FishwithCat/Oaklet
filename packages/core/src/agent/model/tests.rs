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
    let delta = apply_sse_line(": keep-alive", &mut content, &mut reasoning, &mut calls).unwrap();
    assert!(delta.content.is_none() && delta.reasoning.is_none());
    let delta = apply_sse_line("data: [DONE]", &mut content, &mut reasoning, &mut calls).unwrap();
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

    let error =
        apply_sse_line("data: {not json", &mut content, &mut reasoning, &mut calls).unwrap_err();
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
