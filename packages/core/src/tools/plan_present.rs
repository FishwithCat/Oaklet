//! Capture the structured plan a planning turn submits for review.
//!
//! The final assistant reply is still the fallback card content, but this tool
//! carries the objective, ordered steps, risks, and open questions the review
//! view needs without scraping Markdown.

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer, Error as _};
use serde_json::{Value, json};

use super::{Tool, ToolAccess, ToolContext, ToolError, ToolOutput, parse_args};
use crate::store::{PlanDetails, PlanStep};

const MAX_STEPS: usize = 20;
const MAX_ITEMS: usize = 20;
const MAX_TEXT_CHARS: usize = 20_000;
const MAX_FIELD_CHARS: usize = 2_000;
const MAX_TITLE_CHARS: usize = 300;

pub struct PresentPlan;

/// Parse and validate the JSON object a planning model returns.
///
/// Queue decomposition shares field and dependency validation with `present_plan`.
/// The planner reports `dependsOn` zero-based; `PlanDetails` stores one-based.
pub(crate) fn details_from_json(value: Value) -> Result<PlanDetails, String> {
    let args: Args =
        serde_json::from_value(value).map_err(|error| format!("Invalid plan JSON: {error}"))?;
    normalize(args, true).map_err(|error| error.to_string())
}

/// Recheck a saved plan using its existing one-based dependency numbers.
pub(crate) fn validated_plan(details: &PlanDetails) -> Option<PlanDetails> {
    let args = serde_json::from_value(serde_json::to_value(details).ok()?).ok()?;
    normalize(args, false).ok()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Args {
    objective: OneOrMany<String>,
    changes: OneOrMany<String>,
    steps: OneOrMany<StepArgs>,
    #[serde(default)]
    risks: OneOrMany<String>,
    #[serde(default)]
    questions: OneOrMany<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StepArgs {
    title: OneOrMany<String>,
    outcome: OneOrMany<String>,
    #[serde(default)]
    files: OneOrMany<String>,
    #[serde(default)]
    components: OneOrMany<String>,
    #[serde(default)]
    depends_on: OneOrMany<u64>,
    verification: OneOrMany<String>,
}

/// A model may return a field as one value or a list of values.
enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for OneOrMany<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::Array(items) => items
                .into_iter()
                .map(|item| serde_json::from_value(item).map_err(D::Error::custom))
                .collect::<Result<Vec<_>, _>>()
                .map(Self::Many),
            value => serde_json::from_value(value)
                .map(Self::One)
                .map_err(D::Error::custom),
        }
    }
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            Self::One(value) => vec![value],
            Self::Many(items) => items,
        }
    }
}

impl OneOrMany<String> {
    fn into_text(self) -> String {
        self.into_vec().join("\n")
    }
}

impl<T> Default for OneOrMany<T> {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl Tool for PresentPlan {
    fn name(&self) -> &str {
        "present_plan"
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::ReadOnly
    }

    fn plan_only(&self) -> bool {
        true
    }

    fn description(&self) -> &'static str {
        "Submit the complete plan to the review card once, then reply briefly."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "objective": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Motivation and intended outcome."
                },
                "changes": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Natural-language approach and affected code and components."
                },
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_STEPS,
                    "description": "Implementation steps in execution order.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "minLength": 1 },
                            "outcome": {
                                "type": "string",
                                "minLength": 1,
                                "description": "What is true when this step is finished."
                            },
                            "files": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Workspace-relative files or paths this step touches."
                            },
                            "components": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Architecture element and relation IDs for this step."
                            },
                            "dependsOn": {
                                "type": "array",
                                "items": { "type": "integer", "minimum": 1 },
                                "description": "One-based numbers of earlier steps that must finish first."
                            },
                            "verification": {
                                "type": "string",
                                "minLength": 1,
                                "description": "Specific verification command or manual check."
                            }
                        },
                        "required": ["title", "outcome", "verification"],
                        "additionalProperties": false
                    }
                },
                "risks": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Risks that could change the implementation decision."
                },
                "questions": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Decisions the user should settle before implementation starts."
                }
            },
            "required": ["objective", "changes", "steps"],
            "additionalProperties": false
        })
    }

    fn summary(&self, _args: &Value) -> String {
        "present plan".into()
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(args)?;
            if let OneOrMany::Many(steps) = &args.steps
                && steps.len() > MAX_STEPS
            {
                return Err(ToolError::InvalidArguments(format!(
                    "A plan can have at most {MAX_STEPS} implementation steps."
                )));
            }
            let details = normalize(args, false)?;
            ctx.record_plan_details(&details);
            Ok(ToolOutput::text(
                "Plan review content recorded. Reply briefly that the plan is ready, and wait for the user to confirm or revise it. Do not repeat every step in the final reply.",
            ))
        })
    }
}

fn normalize(args: Args, zero_based: bool) -> Result<PlanDetails, ToolError> {
    let Args {
        objective,
        changes,
        steps,
        risks,
        questions,
    } = args;
    let objective = trimmed(&objective.into_text(), "objective", MAX_TEXT_CHARS)?;
    let changes = trimmed(&changes.into_text(), "changes", MAX_TEXT_CHARS)?;
    let steps = steps.into_vec();
    if steps.is_empty() {
        return Err(ToolError::InvalidArguments(
            "A plan needs at least one implementation step.".into(),
        ));
    }
    let count = steps.len();
    let mut normalized = Vec::with_capacity(count);
    for (index, step) in steps.into_iter().enumerate() {
        let number = index + 1;
        let title = trimmed(&step.title.into_text(), "step title", MAX_TITLE_CHARS)?;
        let outcome = trimmed(&step.outcome.into_text(), "step outcome", MAX_FIELD_CHARS)?;
        let verification = trimmed(
            &step.verification.into_text(),
            "step verification",
            MAX_FIELD_CHARS,
        )?;
        let files = step.files.into_vec();
        let components = step.components.into_vec();
        if files.len() > MAX_ITEMS || components.len() > MAX_ITEMS {
            return Err(ToolError::InvalidArguments(format!(
                "Step {number} can reference at most {MAX_ITEMS} files and {MAX_ITEMS} components."
            )));
        }
        let files = files
            .into_iter()
            .map(|file| file.trim().to_string())
            .filter(|file| !file.is_empty())
            .collect();
        let components = components
            .into_iter()
            .map(|component| component.trim().to_string())
            .filter(|component| !component.is_empty())
            .collect();
        let mut depends_on = step.depends_on.into_vec();
        if zero_based {
            for dependency in &mut depends_on {
                *dependency = dependency.saturating_add(1);
            }
        }
        depends_on.sort_unstable();
        depends_on.dedup();
        if let Some(dependency) = depends_on
            .iter()
            .find(|dependency| **dependency == 0 || **dependency as usize >= number)
        {
            return Err(ToolError::InvalidArguments(format!(
                "Step {number} depends on step {dependency}; dependencies must point to an earlier step."
            )));
        }
        normalized.push(PlanStep {
            title,
            outcome,
            files,
            components,
            depends_on,
            verification,
        });
    }
    Ok(PlanDetails {
        objective,
        changes,
        steps: normalized,
        risks: strings(risks, "risk")?,
        questions: strings(questions, "question")?,
    })
}

fn strings(items: OneOrMany<String>, label: &str) -> Result<Vec<String>, ToolError> {
    let items = items.into_vec();
    if items.len() > MAX_ITEMS {
        return Err(ToolError::InvalidArguments(format!(
            "A plan can have at most {MAX_ITEMS} {label}s."
        )));
    }
    items
        .into_iter()
        .map(|item| trimmed(&item, label, MAX_FIELD_CHARS))
        .collect()
}

fn trimmed(value: &str, label: &str, limit: usize) -> Result<String, ToolError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(ToolError::InvalidArguments(format!(
            "The plan {label} cannot be empty."
        )));
    }
    if value.chars().count() > limit {
        return Err(ToolError::InvalidArguments(format!(
            "The plan {label} is too long (limit {limit} characters)."
        )));
    }
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::context;

    #[test]
    fn normalizes_and_records_the_review_content() {
        let (mut ctx, root, _handle) = context("present-plan");
        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
        ctx.plan_details = Some(slot.clone());
        let details = normalize(
            serde_json::from_value(json!({
                "objective": " Add a worker ",
                "changes": "Route jobs through a queue.",
                "steps": [
                    {
                        "title": "Add the queue",
                        "outcome": "Jobs can be enqueued.",
                        "files": ["src/queue.rs", " "],
                        "components": ["api.queue"],
                        "verification": "cargo test queue"
                    },
                    {
                        "title": "Start the worker",
                        "outcome": "Queued jobs run.",
                        "dependsOn": [1, 1],
                        "verification": "cargo test worker"
                    }
                ],
                "risks": ["Queue delivery is at least once."],
                "questions": ["Should retries be bounded?"]
            }))
            .unwrap(),
            false,
        )
        .unwrap();
        assert_eq!(details.objective, "Add a worker");
        assert_eq!(details.steps.len(), 2);
        assert_eq!(details.steps[0].files, vec!["src/queue.rs"]);
        assert_eq!(details.steps[1].depends_on, vec![1]);
        ctx.record_plan_details(&details);
        assert_eq!(
            slot.lock().unwrap().as_ref().unwrap().questions,
            vec!["Should retries be bounded?"]
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn rejects_forward_dependencies_and_empty_steps() {
        let base = json!({
            "objective": "Do it",
            "changes": "Change it",
            "steps": [{
                "title": "One",
                "outcome": "Done",
                "dependsOn": [1],
                "verification": "check"
            }]
        });
        let args: Args = serde_json::from_value(base).unwrap();
        let error = normalize(args, false).unwrap_err();
        assert!(matches!(error, ToolError::InvalidArguments(_)));

        let empty: Args = serde_json::from_value(json!({
            "objective": "Do it",
            "changes": "Change it",
            "steps": []
        }))
        .unwrap();
        assert!(matches!(
            normalize(empty, false),
            Err(ToolError::InvalidArguments(_))
        ));
    }

    #[test]
    fn shares_normalization_with_queue_decomposition() {
        let details = details_from_json(json!({
            "objective": "Ship it",
            "changes": "Add the queue",
            "steps": [{
                "title": "Add the table",
                "outcome": "The table exists",
                "files": ["src/store.rs"],
                "verification": "cargo test"
            }],
            "risks": [],
            "questions": []
        }))
        .unwrap();
        assert_eq!(details.steps[0].title, "Add the table");

        let error = details_from_json(json!({
            "objective": "Ship it",
            "changes": "Add the queue",
            "steps": [{
                "title": "Add the table",
                "outcome": "The table exists",
                "dependsOn": [1],
                "verification": "cargo test"
            }]
        }))
        .unwrap_err();
        assert!(error.contains("earlier"), "{error}");

        let error = details_from_json(json!({
            "objective": "Ship it",
            "changes": "Add the queue",
            "steps": []
        }))
        .unwrap_err();
        assert!(error.contains("at least one"), "{error}");
    }

    #[test]
    fn accepts_prose_split_across_several_strings() {
        let details = details_from_json(json!({
            "objective": ["Ship the queue", "Keep the plan order"],
            "changes": ["Add the table", "Render the board"],
            "steps": [{
                "title": ["Add the table"],
                "outcome": "The table exists",
                "verification": ["cargo test", "cargo clippy --all-targets"]
            }],
            "risks": ["Delivery is at least once"],
            "questions": ["Bound retries?"]
        }))
        .unwrap();
        assert_eq!(details.objective, "Ship the queue\nKeep the plan order");
        assert_eq!(details.changes, "Add the table\nRender the board");
        assert_eq!(details.steps[0].title, "Add the table");
        assert_eq!(
            details.steps[0].verification,
            "cargo test\ncargo clippy --all-targets"
        );
        assert_eq!(details.risks, vec!["Delivery is at least once"]);
    }

    #[test]
    fn rejects_a_prose_field_that_is_neither_string_nor_list() {
        let error = details_from_json(json!({
            "objective": { "text": "Ship it" },
            "changes": "Add the queue",
            "steps": []
        }))
        .unwrap_err();
        assert!(
            error.contains("Invalid plan JSON") && error.contains("expected a string"),
            "{error}"
        );
    }

    #[test]
    fn accepts_scalar_values_for_list_fields() {
        let details = details_from_json(json!({
            "objective": "Ship the editor",
            "changes": "Update the Swift editor",
            "steps": [{
                "title": "Update the editor",
                "outcome": "The editor builds",
                "files": "Sources/Meowshot.swift",
                "components": "Editor",
                "verification": "swift build"
            }, {
                "title": "Add a test",
                "outcome": "The test passes",
                "dependsOn": 0,
                "verification": "swift test"
            }],
            "risks": "Delivery is at least once",
            "questions": "Bound retries?"
        }))
        .unwrap();
        assert_eq!(details.steps[0].files, vec!["Sources/Meowshot.swift"]);
        assert_eq!(details.steps[0].components, vec!["Editor"]);
        assert_eq!(details.steps[1].depends_on, vec![1]);
        assert_eq!(details.risks, vec!["Delivery is at least once"]);
        assert_eq!(details.questions, vec!["Bound retries?"]);
    }

    #[test]
    fn accepts_a_single_step_object() {
        let details = details_from_json(json!({
            "objective": "Ship it",
            "changes": "Update the editor",
            "steps": {
                "title": "Update the editor",
                "outcome": "The editor builds",
                "verification": "swift build"
            }
        }))
        .unwrap();
        assert_eq!(details.steps.len(), 1);
        assert!(details.steps[0].files.is_empty());
    }

    #[test]
    fn shifts_zero_based_dependencies_to_one_based() {
        let details = details_from_json(json!({
            "objective": "Ship it",
            "changes": "Update the editor",
            "steps": [{
                "title": "One",
                "outcome": "One works",
                "verification": "check one"
            }, {
                "title": "Two",
                "outcome": "Two works",
                "dependsOn": [0],
                "verification": "check two"
            }, {
                "title": "Three",
                "outcome": "Three works",
                "dependsOn": [0, 1],
                "verification": "check three"
            }]
        }))
        .unwrap();
        assert_eq!(details.steps[1].depends_on, vec![1]);
        assert_eq!(details.steps[2].depends_on, vec![1, 2]);
    }
}
