//! Render the planner prompt and decode the model's plan.

use std::time::Duration;

use serde_json::{Value, json};

use crate::app::config::AppConfig;
use crate::store::{PlanDetails, PlanRecord, PlanStep};
use crate::tools::cap;

const PLANNER_TIMEOUT: Duration = Duration::from_secs(150);
const MAX_OUTPUT_TOKENS: usize = 8_192;

const PLANNER_SYSTEM: &str = "\
You are Oaklet's task planner. The user has queued a discussion for execution.
Turn the discussion into a task a coding agent can execute one step at a time.
Return exactly one JSON object with no Markdown fences or explanation.

Fields:
objective (string), changes (string),
steps (array of objects with title, outcome, and verification strings, files and components arrays of strings, and a dependsOn array of numbers),
risks (array of strings), questions (array of strings)

Rules:
- Choose the number of steps based on the work discussed and list them in execution order.
- Make each step small enough for one focused change and independently verifiable.
- Use zero-based step indices in dependsOn. Reference only earlier steps and use [] when there are no dependencies.
- Use workspace-relative paths in files.
- Keep the scope to the work requested in the discussion. Exclude additional refactors, optimizations, and speculative features.
- Preserve the order and scope of any existing plan in the discussion.
- Put unresolved decisions in questions for the user.
- Provide non-empty objective and changes strings and non-empty title, outcome, and verification strings for each step.
- Keep steps, files, components, dependsOn, risks, and questions as arrays, even for a single item.
- Keep objective, changes, title, outcome, and verification as single strings. Join multiple points with newlines.";

pub(super) struct DecomposeInput {
    pub(super) note: String,
    pub(super) plan: Option<PlanRecord>,
    pub(super) transcript: String,
    pub(super) documents: Vec<(String, String)>,
}

fn render_plan(plan: &PlanRecord) -> String {
    let mut text = String::new();
    if let Some(details) = &plan.details {
        text.push_str("Objective:\n");
        text.push_str(details.objective.trim());
        text.push_str("\n\nChanges:\n");
        text.push_str(details.changes.trim());
        text.push_str("\n\nSteps (numbered from 0):\n");
        for (index, step) in details.steps.iter().enumerate() {
            text.push_str(&format!(
                "{}. {}\nOutcome: {}\nFiles: {}\nComponents: {}\nDepends on: {}\nVerification: {}\n",
                index,
                step.title,
                step.outcome,
                join_or_none(&step.files),
                join_or_none(&step.components),
                depends_on(step),
                step.verification,
            ));
        }
        if !details.risks.is_empty() {
            text.push_str("\nRisks:\n");
            for risk in &details.risks {
                text.push_str("- ");
                text.push_str(risk);
                text.push('\n');
            }
        }
        if !details.questions.is_empty() {
            text.push_str("\nQuestions:\n");
            for question in &details.questions {
                text.push_str("- ");
                text.push_str(question);
                text.push('\n');
            }
        }
    }
    if !plan.steps.trim().is_empty() {
        text.push_str("\nPlan Markdown:\n");
        text.push_str(plan.steps.trim());
        text.push('\n');
    }
    text
}

fn join_or_none(items: &[String]) -> String {
    if items.is_empty() {
        "none".into()
    } else {
        items.join(", ")
    }
}

/// Render one-based dependencies as the zero-based numbers the planner outputs.
fn depends_on(step: &PlanStep) -> String {
    if step.depends_on.is_empty() {
        "none".into()
    } else {
        step.depends_on
            .iter()
            .map(|dependency| dependency.saturating_sub(1).to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn decompose_prompt(input: &DecomposeInput) -> String {
    let mut prompt = String::new();
    if !input.note.is_empty() {
        prompt.push_str("# Queue note\n");
        prompt.push_str(&input.note);
        prompt.push_str("\n\n");
    }
    if let Some(plan) = &input.plan {
        let planned = render_plan(plan);
        if !planned.trim().is_empty() {
            prompt.push_str("# Latest plan\n");
            prompt.push_str(&planned);
            prompt.push('\n');
        }
    }
    if !input.documents.is_empty() {
        prompt.push_str("# Plan documents\n");
        for (path, text) in &input.documents {
            prompt.push_str("## ");
            prompt.push_str(path);
            prompt.push('\n');
            prompt.push_str(text.trim());
            prompt.push_str("\n\n");
        }
    }
    prompt.push_str("# Conversation\n");
    prompt.push_str(&input.transcript);
    prompt
}

pub(super) async fn decompose(
    config: &AppConfig,
    input: &DecomposeInput,
) -> Result<PlanDetails, String> {
    let base_url = config.base_url.trim().trim_end_matches('/');
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Err("Base URL must start with http:// or https://.".into());
    }
    let model = config.model.trim();
    if model.is_empty() {
        return Err("Model is required.".into());
    }
    let max_tokens = MAX_OUTPUT_TOKENS.min((config.context_window / 4).max(1));
    let body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": PLANNER_SYSTEM },
            { "role": "user", "content": decompose_prompt(input) },
        ],
        "stream": false,
        "max_tokens": max_tokens,
    });
    let client = crate::shared::http::builder_for(config.proxy_mode)
        .timeout(PLANNER_TIMEOUT)
        .build()
        .map_err(|error| format!("Could not prepare the planning request: {error}"))?;
    let url = format!("{base_url}/chat/completions");
    let mut request = client.post(&url).json(&body);
    let api_key = config.api_key.trim();
    if !api_key.is_empty() {
        request = request.bearer_auth(api_key);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Could not reach {base_url}: {error}"))?;
    let status = response.status();
    let payload = response
        .text()
        .await
        .map_err(|error| format!("Could not read the planning response: {error}"))?;
    if !status.is_success() {
        return Err(format!(
            "Task planning failed ({status}): {}",
            cap(payload, 2_000)
        ));
    }
    let value: Value = serde_json::from_str(&payload)
        .map_err(|error| format!("Malformed planning response: {error}"))?;
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        return Err(format!(
            "Task planning failed: {}",
            cap(error.to_string(), 2_000)
        ));
    }
    let content = response_content(&value)
        .ok_or_else(|| "The planner returned no plan content.".to_string())?;
    let object = json_object(&content)
        .ok_or_else(|| "The planner did not return a JSON object.".to_string())?;
    let json: Value = serde_json::from_str(object)
        .map_err(|error| format!("The planner returned invalid JSON: {error}"))?;
    crate::tools::details_from_json(json)
}

fn response_content(value: &Value) -> Option<String> {
    let content = value
        .pointer("/choices/0/message/content")
        .or_else(|| value.pointer("/choices/0/text"))?;
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(object) => object.get("text")?.as_str()?.to_string(),
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

fn json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    (end > start).then(|| &raw[start..=end])
}

#[cfg(test)]
mod tests {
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
        let prompt = decompose_prompt(&input);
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
        assert_eq!(body["max_tokens"], MAX_OUTPUT_TOKENS);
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
}
