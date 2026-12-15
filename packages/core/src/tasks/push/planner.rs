//! Render the planner prompt and decode the model's plan.

use std::time::Duration;

use serde_json::{Value, json};

use crate::app::config::AppConfig;
use crate::shared::context::{estimate_tokens, output_reserve};
use crate::store::{PlanDetails, PlanRecord, PlanStep};
use crate::tools::cap;

mod response;
#[cfg(test)]
mod tests;
use response::{Failure, Recovery, request_plan};

const PLANNER_TIMEOUT: Duration = Duration::from_secs(150);
const MAX_ATTEMPTS: usize = 3;
const DEFAULT_OUTPUT: usize = 8_192;
const DEEPSEEK_OUTPUT: usize = 16_384;
const MAX_OUTPUT: usize = 32_768;
// At this point even a full transcript and document are down to 512 characters each.
const MAX_REDUCTION: usize = 7;

const PLANNER_SYSTEM: &str = r#"You are Oaklet's task planner. The user has queued a discussion for execution.
Turn the discussion into a task a coding agent can execute one step at a time.
Return exactly one JSON object with no Markdown fences or explanation.

Fields:
objective (string), changes (string),
steps (array of objects with title, outcome, and verification strings, files and components arrays of strings, and a dependsOn array of numbers),
risks (array of strings), questions (array of strings)

Example JSON:
{"objective":"Show queued work","changes":"Add a task list","steps":[{"title":"Render tasks","outcome":"Queued tasks appear in order","files":["src/queue.tsx"],"components":[],"dependsOn":[],"verification":"Run the queue view tests"}],"risks":[],"questions":[]}

Rules:
- Choose the number of steps based on the work discussed and list them in execution order.
- Make each step small enough for one focused change and independently verifiable.
- Use zero-based step indices in dependsOn. Reference only earlier steps and use [] when there are no dependencies.
- Use workspace-relative paths in files.
- Keep the scope to the work requested in the discussion. Exclude additional refactors, optimizations, and speculative features.
- Preserve the order and scope of an existing plan unless later user messages or the queue note change them. The queue note takes precedence.
- Put unresolved decisions in questions for the user.
- Provide non-empty objective and changes strings and non-empty title, outcome, and verification strings for each step.
- Keep steps, files, components, dependsOn, risks, and questions as arrays, even for a single item.
- Keep objective, changes, title, outcome, and verification as single strings. Join multiple points with newlines."#;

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

fn decompose_prompt(input: &DecomposeInput, reduction: usize) -> String {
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
            let limit = (super::MAX_DOCUMENT_BYTES >> reduction).max(512);
            prompt.push_str(&cap(text.trim().to_owned(), limit));
            prompt.push_str("\n\n");
        }
    }
    prompt.push_str("# Conversation\n");
    let limit = (super::MAX_TRANSCRIPT_CHARS >> reduction).max(512);
    if let Some((index, ch)) = input.transcript.char_indices().rev().nth(limit) {
        prompt.push_str(super::TRUNCATED_HEADER);
        prompt.push_str(&input.transcript[index + ch.len_utf8()..]);
    } else {
        prompt.push_str(&input.transcript);
    }
    prompt
}

/// Only the official endpoint gets DeepSeek-specific parameters. Compatible
/// endpoints can reject JSON mode and fall back to the schema in the prompt.
struct PlanningRequest {
    thinking_off: bool,
    json_mode: bool,
    output: usize,
    reduction: usize,
    correction: Option<String>,
}

impl PlanningRequest {
    fn new(url: &reqwest::Url) -> Self {
        let deepseek = url.host_str() == Some("api.deepseek.com");
        Self {
            thinking_off: deepseek,
            json_mode: true,
            output: if deepseek {
                DEEPSEEK_OUTPUT
            } else {
                DEFAULT_OUTPUT
            },
            reduction: 0,
            correction: None,
        }
    }

    fn body(&mut self, config: &AppConfig, input: &DecomposeInput) -> Result<Value, String> {
        // Reserve room for a complete response. Never cut the queue note or
        // the plan itself to make a request appear to fit.
        let window = config.context_window;
        let reserve = self.output.min(output_reserve(window));
        loop {
            let mut prompt = decompose_prompt(input, self.reduction);
            if let Some(correction) = &self.correction {
                prompt.push_str("\n\n# Retry instructions\n");
                prompt.push_str(correction);
            }
            let messages = [
                json!({ "role": "system", "content": PLANNER_SYSTEM }),
                json!({ "role": "user", "content": prompt }),
            ];
            let remaining = window.saturating_sub(estimate_tokens(&messages) + 128);
            if remaining < reserve.max(1) {
                if self.reduction >= MAX_REDUCTION {
                    return Err("The plan and queue note exceed the model context window. Shorten them or choose a larger window.".into());
                }
                self.reduction += 1;
                continue;
            }
            let mut body = json!({
                "model": config.model.trim(),
                "messages": messages,
                "stream": false,
                "max_tokens": self.output.min(remaining).min(window / 2),
            });
            if self.thinking_off {
                body["thinking"] = json!({"type": "disabled"});
            }
            if self.json_mode {
                body["response_format"] = json!({"type": "json_object"});
            }
            return Ok(body);
        }
    }

    fn recover(&mut self, failure: &Failure, attempt: usize) -> Option<Duration> {
        match failure.recovery {
            Recovery::Stop => return None,
            Recovery::Backoff(delay) => {
                return Some(delay.unwrap_or(Duration::from_secs(1 << (attempt - 1))));
            }
            Recovery::Compatibility if self.json_mode || self.thinking_off => {
                self.json_mode = false;
                self.thinking_off = false;
            }
            Recovery::Compatibility => return None,
            Recovery::Length | Recovery::Context | Recovery::Empty => {
                self.reduction = (self.reduction + 1).min(MAX_REDUCTION);
                match failure.recovery {
                    Recovery::Length => self.output = (self.output * 2).min(MAX_OUTPUT),
                    Recovery::Context => self.output /= 2,
                    // A provider may replace invalid JSON with whitespace.
                    // On repeated empty replies, use just the prompt schema.
                    Recovery::Empty if attempt > 1 => self.json_mode = false,
                    _ => {}
                }
                self.correction = Some("Return one concise, complete JSON plan. Keep each field brief and include every requested change.".into());
            }
            Recovery::Repair => {
                self.correction = Some(format!(
                    "Regenerate the complete JSON plan. Fix this validation error from the last attempt: {}",
                    cap(failure.message.clone(), 500)
                ));
            }
        }
        Some(Duration::ZERO)
    }
}

pub(super) async fn decompose(
    config: &AppConfig,
    input: &DecomposeInput,
) -> Result<PlanDetails, String> {
    let base_url = config.base_url.trim().trim_end_matches('/');
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Err("Base URL must start with http:// or https://.".into());
    }
    if config.model.trim().is_empty() {
        return Err("Model is required.".into());
    }
    let url = reqwest::Url::parse(&format!("{base_url}/chat/completions"))
        .map_err(|error| format!("Invalid planning URL: {error}"))?;
    let client = crate::shared::http::builder_for(config.proxy_mode)
        .connect_timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("Could not prepare the planning request: {error}"))?;
    let mut plan = PlanningRequest::new(&url);
    // Dropping this future on cancellation also stops a pending backoff.
    tokio::time::timeout(PLANNER_TIMEOUT, async {
        let mut attempt = 1;
        loop {
            let body = plan.body(config, input)?;
            let mut request = client.post(url.clone()).json(&body);
            let key = config.api_key.trim();
            if !key.is_empty() {
                request = request.bearer_auth(key);
            }
            let failure = match request_plan(request).await {
                Ok(details) => return Ok(details),
                Err(failure) => failure,
            };
            if attempt == MAX_ATTEMPTS {
                return Err(format!(
                    "Task planning failed after {attempt} attempts. {}",
                    failure.message
                ));
            }
            let Some(delay) = plan.recover(&failure, attempt) else {
                return Err(failure.message);
            };
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            attempt += 1;
        }
    })
    .await
    .map_err(|_| {
        format!(
            "Task planning timed out after {} seconds.",
            PLANNER_TIMEOUT.as_secs()
        )
    })?
}
