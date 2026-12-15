//! Classify provider failures before attempting to decode the plan.

use std::time::Duration;

use reqwest::{RequestBuilder, StatusCode};
use serde_json::Value;

use super::super::content_text;
use crate::agent::{is_context_overflow, is_transient_status, retry_after};
use crate::store::PlanDetails;
use crate::tools::{cap, details_from_json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Recovery {
    Stop,
    Backoff(Option<Duration>),
    Compatibility,
    Context,
    Length,
    Empty,
    Repair,
}

#[derive(Debug)]
pub(super) struct Failure {
    pub message: String,
    pub recovery: Recovery,
}

impl Failure {
    fn new(recovery: Recovery, message: impl Into<String>) -> Self {
        Self {
            recovery,
            message: message.into(),
        }
    }

    fn transport(error: reqwest::Error) -> Self {
        let recovery = if error.is_builder() {
            Recovery::Stop
        } else {
            Recovery::Backoff(None)
        };
        Self::new(
            recovery,
            format!("Planning request failed: {}", error.without_url()),
        )
    }
}

fn http_failure(status: StatusCode, payload: String, delay: Option<Duration>) -> Failure {
    let detail = payload.to_ascii_lowercase();
    let recovery = if is_transient_status(status) {
        Recovery::Backoff(delay)
    } else if matches!(status.as_u16(), 400 | 413 | 422) && is_context_overflow(&detail) {
        Recovery::Context
    } else if matches!(status.as_u16(), 400 | 422)
        && ["response_format", "json_object", "json mode", "thinking"]
            .iter()
            .any(|name| detail.contains(name))
    {
        Recovery::Compatibility
    } else {
        Recovery::Stop
    };
    Failure::new(
        recovery,
        format!("Task planning failed ({status}): {}", cap(payload, 2_000)),
    )
}

pub(super) async fn request_plan(request: RequestBuilder) -> Result<PlanDetails, Failure> {
    let response = request.send().await.map_err(Failure::transport)?;
    let status = response.status();
    let delay = retry_after(response.headers());
    let payload = response.text().await.map_err(Failure::transport)?;
    if !status.is_success() {
        return Err(http_failure(status, payload, delay));
    }
    let value: Value = serde_json::from_str(&payload).map_err(|error| {
        Failure::new(
            Recovery::Backoff(None),
            format!("Malformed planning response: {error}"),
        )
    })?;
    if let Some(error) = value.get("error").filter(|error| !error.is_null()) {
        return Err(Failure::new(
            Recovery::Stop,
            format!("Task planning failed: {}", cap(error.to_string(), 2_000)),
        ));
    }
    decode(&value)
}

pub(super) fn decode(value: &Value) -> Result<PlanDetails, Failure> {
    let choice = &value["choices"][0];
    if choice["message"]["refusal"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return Err(Failure::new(
            Recovery::Stop,
            "The model declined to generate a plan.",
        ));
    }
    match choice["finish_reason"].as_str() {
        None | Some("stop" | "end_turn" | "stop_sequence") => {}
        Some("length") => {
            return Err(Failure::new(
                Recovery::Length,
                "The planner reached the token limit before finishing the plan.",
            ));
        }
        Some("content_filter") => {
            return Err(Failure::new(
                Recovery::Stop,
                "The provider filtered the planning response.",
            ));
        }
        Some("insufficient_system_resource" | "aborted") => {
            return Err(Failure::new(
                Recovery::Backoff(None),
                "The provider interrupted plan generation.",
            ));
        }
        Some(reason) => {
            return Err(Failure::new(
                Recovery::Stop,
                format!("The planner stopped unexpectedly ({reason})."),
            ));
        }
    }

    // Check each candidate for usable text before falling back. Reasoning is
    // never the final answer, even if it happens to contain a JSON object.
    let content = content_text(&choice["message"]["content"])
        .or_else(|| content_text(&choice["text"]))
        .ok_or_else(|| Failure::new(Recovery::Empty, "The planner returned no plan content."))?;
    let object = content
        .find('{')
        .zip(content.rfind('}'))
        .and_then(|(start, end)| content.get(start..=end))
        .ok_or_else(|| {
            Failure::new(
                Recovery::Repair,
                "The planner did not return a JSON object.",
            )
        })?;
    let json = serde_json::from_str(object).map_err(|error| {
        Failure::new(
            Recovery::Repair,
            format!("The planner returned invalid JSON: {error}"),
        )
    })?;
    details_from_json(json).map_err(|error| Failure::new(Recovery::Repair, error))
}
