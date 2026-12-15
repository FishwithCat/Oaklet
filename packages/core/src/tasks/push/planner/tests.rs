use super::*;
use crate::tasks::test_support::{config, plan_body, planner_response, server};

#[test]
fn prompt_includes_notes_plans_documents_and_the_transcript_in_order() {
    let plan = PlanRecord {
        version: 2,
        status: crate::store::PlanStatus::Pending,
        steps: "1. Keep the order".into(),
        details: Some(PlanDetails {
            objective: "Ship the queue".into(),
            changes: "Add a board".into(),
            steps: vec![PlanStep {
                title: "Add cards".into(),
                outcome: "Cards render".into(),
                files: vec!["src/queue.tsx".into()],
                components: Vec::new(),
                depends_on: vec![1],
                verification: "pnpm test".into(),
            }],
            risks: vec!["Large plans".into()],
            questions: vec!["Read-only?".into()],
        }),
        validation: None,
    };
    let input = DecomposeInput {
        note: "focus on the board".into(),
        plan: Some(plan),
        transcript: "User: hello\n\nAssistant: hi".into(),
        documents: vec![("docs/queue.md".into(), "Document body".into())],
    };
    let prompt = decompose_prompt(&input, 0);
    let note = prompt.find("# Queue note").unwrap();
    let plan = prompt.find("# Latest plan").unwrap();
    let documents = prompt.find("# Plan documents").unwrap();
    let chat = prompt.find("# Conversation").unwrap();
    assert!(note < plan && plan < documents && documents < chat);
    assert!(prompt.contains("focus on the board"));
    assert!(prompt.contains("Keep the order"));
    assert!(prompt.contains("Document body"));
    assert!(prompt.contains("Steps (numbered from 0)"));
    assert!(prompt.contains("0. Add cards"));
    assert!(prompt.contains("Depends on: 0"));
}

#[tokio::test]
async fn planner_request_uses_the_configured_model_and_parses_fenced_json() {
    let fenced = format!("```json\n{}\n```", plan_body());
    let (base_url, seen, handle) = server(&planner_response(&fenced));
    let config = config(base_url);
    let input = DecomposeInput {
        note: "focus on the board".into(),
        plan: None,
        transcript: "User: build it".into(),
        documents: Vec::new(),
    };
    let details = decompose(&config, &input).await.unwrap();
    assert_eq!(details.objective, "Implement the Queue view");
    assert_eq!(details.steps.len(), 2);
    assert_eq!(details.steps[1].depends_on, vec![1]);

    let request = seen.lock().unwrap().clone();
    assert!(request.starts_with("POST /chat/completions"));
    assert!(
        request
            .to_ascii_lowercase()
            .contains("authorization: bearer secret")
    );
    let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["model"], "planner");
    assert_eq!(body["stream"], false);
    assert_eq!(body["max_tokens"], DEFAULT_OUTPUT);
    assert!(body.get("tools").is_none());
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(
        body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("You are Oaklet's task planner.")
    );
    assert!(
        body["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("focus on the board")
    );
    handle.join().unwrap();
}

fn input() -> DecomposeInput {
    DecomposeInput {
        note: "keep the board".into(),
        plan: None,
        transcript: "User: build it".into(),
        documents: Vec::new(),
    }
}

#[test]
fn deepseek_options_are_scoped_and_large_inputs_leave_output_room() {
    let mut config = config("https://api.deepseek.com/v1".into());
    let mut request = PlanningRequest::new(&config.base_url.parse().unwrap());
    let body = request.body(&config, &input()).unwrap();
    assert_eq!(body["thinking"]["type"], "disabled");
    assert_eq!(body["response_format"]["type"], "json_object");
    assert_eq!(body["max_tokens"], DEEPSEEK_OUTPUT);

    config.context_window = 8192;
    let mut input = input();
    input.transcript = format!("{}用户最新要求", "文".repeat(30000));
    input.documents.push(("plan.md".into(), "字".repeat(10000)));
    let body = request.body(&config, &input).unwrap();
    let prompt = body["messages"][1]["content"].as_str().unwrap();
    assert!(prompt.contains(&input.note));
    assert!(prompt.ends_with("用户最新要求"));
    let tokens = estimate_tokens(body["messages"].as_array().unwrap());
    let output = body["max_tokens"].as_u64().unwrap() as usize;
    assert!(output >= 2048 && tokens + output <= config.context_window);
    input.note = "字".repeat(9000);
    assert!(request.body(&config, &input).is_err());
}

#[test]
fn decoder_falls_back_only_to_final_text_and_rejects_unfinished_plans() {
    for content in [Value::Null, json!("  "), json!([])] {
        let choice = json!({"message":{"content":content},"text":plan_body()});
        assert!(response::decode(&json!({"choices":[choice]})).is_ok());
    }
    for (reason, recovery) in [
        ("length", Recovery::Length),
        ("content_filter", Recovery::Stop),
        ("stop", Recovery::Empty),
        ("insufficient_system_resource", Recovery::Backoff(None)),
    ] {
        let choice = json!({"message":{"content":null,"reasoning_content":plan_body()},"finish_reason":reason});
        let failure = response::decode(&json!({"choices":[choice]})).unwrap_err();
        assert_eq!(failure.recovery, recovery);
    }
    let choice = json!({"message":{"content":plan_body()},"finish_reason":"length"});
    assert_eq!(
        response::decode(&json!({"choices":[choice]}))
            .unwrap_err()
            .recovery,
        Recovery::Length
    );
}

#[tokio::test]
async fn adapts_to_truncation_then_repairs_dependencies() {
    use crate::compaction::test_support::summary_server_with;
    let truncated = r#"{"choices":[{"message":{"content":null},"finish_reason":"length"}]}"#;
    let mut plan: Value = serde_json::from_str(&plan_body()).unwrap();
    plan["steps"][1]["dependsOn"] = json!([1]);
    let invalid = planner_response(&plan.to_string());
    let valid = planner_response(&plan_body());
    let (url, seen, handle) =
        summary_server_with(vec![(200, truncated), (200, &invalid), (200, &valid)]);
    let mut input = input();
    input.transcript = "Older discussion. ".repeat(2300);
    let details = decompose(&config(url), &input).await.unwrap();
    assert_eq!(details.steps[1].depends_on, vec![1]);
    let requests: Vec<Value> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|body| serde_json::from_str(body).unwrap())
        .collect();
    assert!(requests[0].get("thinking").is_none());
    assert_eq!(requests[0]["max_tokens"], DEFAULT_OUTPUT);
    assert_eq!(requests[1]["max_tokens"], 2 * DEFAULT_OUTPUT);
    let prompt = |index: usize| requests[index]["messages"][1]["content"].as_str().unwrap();
    assert!(prompt(1).len() < prompt(0).len());
    assert!(prompt(2).contains("dependencies must point to an earlier step"));
    handle.join().unwrap();
}

#[tokio::test]
async fn drops_unsupported_options_and_backs_off_on_busy_service() {
    use crate::compaction::test_support::summary_server_with;
    let valid = planner_response(&plan_body());
    let (url, seen, handle) = summary_server_with(vec![
        (422, "unsupported response_format"),
        (503, "busy"),
        (200, &valid),
    ]);
    decompose(&config(url), &input()).await.unwrap();
    let requests = seen.lock().unwrap();
    assert!(requests[0].contains("response_format"));
    assert!(!requests[1].contains("response_format"));
    assert_eq!(requests[1], requests[2]);
    handle.join().unwrap();
}

#[tokio::test]
async fn authentication_failure_does_not_retry() {
    use crate::compaction::test_support::summary_server_with;
    let (url, _, handle) = summary_server_with(vec![(401, "bad key")]);
    let error = decompose(&config(url), &input()).await.unwrap_err();
    assert!(error.contains("401"), "{error}");
    handle.join().unwrap();
}

#[tokio::test]
async fn context_overflow_and_malformed_json_get_distinct_retries() {
    use crate::compaction::test_support::summary_server_with;
    let malformed = planner_response("{broken}");
    let valid = planner_response(&plan_body());
    let (url, seen, handle) = summary_server_with(vec![
        (400, "context_length_exceeded"),
        (200, &malformed),
        (200, &valid),
    ]);
    decompose(&config(url), &input()).await.unwrap();
    let requests = seen.lock().unwrap();
    let second: Value = serde_json::from_str(&requests[1]).unwrap();
    assert_eq!(second["max_tokens"], DEFAULT_OUTPUT / 2);
    assert!(requests[2].contains("invalid JSON"));
    assert!(!requests[2].contains("{broken}"));
    handle.join().unwrap();
}
