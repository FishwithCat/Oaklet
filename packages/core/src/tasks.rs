//! Push a finished chat into the queue and let a model decompose it.
//!
//! The queue command deliberately does not write a chat turn or start a run:
//! it snapshots the conversation, asks a planning model for an ordered plan,
//! and stores a `ready` task.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::app::config::AppConfig;
use crate::app::windows::workspace_for_window;
use crate::store::{
    NewTask, NewUserTurn, PlanDetails, PlanRecord, PlanStep, SessionKind, Store, TaskStatus,
    TaskStepStatus, TaskStepView, TaskView,
};
use crate::tools::{Cancel, Workspace, cap};
use crate::workspace::{
    git,
    worktrees::{self, Checkout, WorktreeRequest},
};
use crate::{AppState, SharedState};

/// Serialize execution, merging, and deletion of the same task.
#[derive(Default)]
pub(crate) struct TaskOperations(Mutex<HashMap<String, Weak<AsyncMutex<()>>>>);

impl TaskOperations {
    async fn lock(&self, task_id: &str) -> OwnedMutexGuard<()> {
        let operation = {
            let mut operations = self.0.lock().unwrap_or_else(|error| error.into_inner());
            operations.retain(|_, operation| operation.strong_count() > 0);
            operations
                .get(task_id)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| {
                    let operation = Arc::new(AsyncMutex::new(()));
                    operations.insert(task_id.to_owned(), Arc::downgrade(&operation));
                    operation
                })
        };
        operation.lock_owned().await
    }
}

const PLANNER_TIMEOUT: Duration = Duration::from_secs(150);
const MAX_OUTPUT_TOKENS: usize = 8_192;
const MAX_MESSAGE_CHARS: usize = 4_000;
const MAX_ASSISTANT_SCAN_CHARS: usize = 20_000;
const MAX_DOCUMENTS: usize = 3;
const MAX_DOCUMENT_BYTES: usize = 32 * 1024;
const MIN_TRANSCRIPT_CHARS: usize = 8_000;
const MAX_TRANSCRIPT_CHARS: usize = 48_000;
const TRUNCATED_HEADER: &str = "[Earlier conversation truncated]\n\n";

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

struct DecomposeInput {
    note: String,
    plan: Option<PlanRecord>,
    transcript: String,
    documents: Vec<(String, String)>,
}

struct Snapshot {
    transcript: String,
    last_assistant: String,
    assistant_messages: usize,
}

/// Extract the optional note after a leading `/push`.
///
/// Only a command token at the start of the message counts. `/pushy`,
/// `please /push`, and `/push,` are ordinary text.
pub(crate) fn push_note(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let command = text.get(..5)?;
    if !command.eq_ignore_ascii_case("/push") {
        return None;
    }
    let rest = &text[5..];
    if rest
        .chars()
        .next()
        .is_some_and(|character| !character.is_whitespace())
    {
        return None;
    }
    Some(rest.trim())
}

pub(crate) const CARD_FINISHED: &str =
    "This card has finished. Use Continue in Queue to retry the failed card.";

/// A card session accepts input only while its card is the live running card.
/// `live` is the caller's in-memory run lookup so the database cannot be the
/// only source of truth for a run that has already settled.
pub(crate) fn guard_card_send(
    store: &Store,
    session_id: &str,
    text: &str,
    live: bool,
) -> Result<(), String> {
    if store.session_kind(session_id)? != Some(SessionKind::TaskCard) {
        return Ok(());
    }
    if push_note(text).is_some() {
        return Err("Card sessions cannot push work to the task queue.".into());
    }
    let Some(task) = store.task_card_session(session_id)? else {
        return Err(CARD_FINISHED.into());
    };
    let card = task
        .steps
        .iter()
        .find(|step| step.session_id.as_deref() == Some(session_id));
    if task.status != TaskStatus::Running
        || !card.is_some_and(|card| card.status == TaskStepStatus::Running)
        || !live
    {
        return Err(CARD_FINISHED.into());
    }
    Ok(())
}

/// Reject commands that do not belong in a card session.
pub(crate) fn guard_card_command(
    store: &Store,
    session_id: &str,
    message: &str,
) -> Result<(), String> {
    if store.session_kind(session_id)? == Some(SessionKind::TaskCard) {
        return Err(message.into());
    }
    Ok(())
}

/// Split a chat into the bounded text a planning request can carry.
fn snapshot(messages: &[Value], budget: usize) -> Snapshot {
    let mut blocks = Vec::new();
    let mut last_assistant = String::new();
    let mut assistant_messages = 0;
    for message in messages {
        let role = message.get("role").and_then(Value::as_str);
        if !matches!(role, Some("user" | "assistant")) {
            continue;
        }
        let Some(text) = message_text(message) else {
            continue;
        };
        let role = role.unwrap_or_default();
        let label = if role == "assistant" {
            assistant_messages += 1;
            last_assistant = truncate_chars(&text, MAX_ASSISTANT_SCAN_CHARS);
            "Assistant"
        } else {
            "User"
        };
        blocks.push((label, truncate_chars(&text, MAX_MESSAGE_CHARS)));
    }

    let budget = budget.max(1);
    let mut selected = Vec::new();
    let mut used = 0;
    let mut truncated = false;
    for (role, text) in blocks.iter().rev() {
        let block = format!("{role}: {text}");
        let size = block.chars().count() + 2;
        if !selected.is_empty() && used + size > budget {
            truncated = true;
            break;
        }
        used += size;
        selected.push(block);
    }
    selected.reverse();
    let mut transcript = selected.join("\n\n");
    if truncated {
        transcript.insert_str(0, TRUNCATED_HEADER);
    }
    Snapshot {
        transcript,
        last_assistant,
        assistant_messages,
    }
}

fn message_text(message: &Value) -> Option<String> {
    let content = message.get("content")?;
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
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn transcript_budget(config: &AppConfig) -> usize {
    config
        .context_window
        .saturating_mul(2)
        .clamp(MIN_TRANSCRIPT_CHARS, MAX_TRANSCRIPT_CHARS)
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut truncated = text
        .chars()
        .take(limit.saturating_sub(1))
        .collect::<String>();
    truncated.push('…');
    truncated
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

fn markdown_paths(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for raw in text.split_whitespace() {
        let raw = raw
            .rsplit_once("](")
            .map_or(raw, |(_, destination)| destination);
        let raw = raw.trim_matches(|character: char| {
            matches!(
                character,
                '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | ';'
            )
        });
        if raw.contains("://") {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        let Some(end) = lower.find(".md") else {
            continue;
        };
        let path = &raw[..end + 3];
        let rest = &raw[end + 3..];
        if rest.chars().next().is_some_and(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        }) || (rest.starts_with('.')
            && rest
                .chars()
                .nth(1)
                .is_some_and(|character| character.is_ascii_alphanumeric()))
        {
            continue;
        }
        if !path.is_empty() {
            paths.push(path.to_string());
        }
    }
    paths
}

fn load_documents(workspace: &Workspace, note: &str, assistant: &str) -> Vec<(String, String)> {
    let mut documents = Vec::new();
    let mut seen = HashSet::new();
    for source in [note, assistant] {
        for path in markdown_paths(source) {
            if documents.len() >= MAX_DOCUMENTS {
                return documents;
            }
            let Ok(resolved) = workspace.resolve(&path) else {
                continue;
            };
            if !resolved.is_file()
                || !resolved
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
            {
                continue;
            }
            let relative = workspace
                .relative(&resolved)
                .to_string_lossy()
                .replace('\\', "/");
            if !seen.insert(relative.clone()) {
                continue;
            }
            let Ok(file) = std::fs::File::open(&resolved) else {
                continue;
            };
            let mut bytes = Vec::new();
            if file
                .take(MAX_DOCUMENT_BYTES as u64)
                .read_to_end(&mut bytes)
                .is_err()
            {
                continue;
            }
            documents.push((relative, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    documents
}

fn task_title(details: &PlanDetails, fallback: &str) -> String {
    let first_line = details.objective.lines().next().unwrap_or("").trim();
    let source = if first_line.is_empty() {
        fallback.trim()
    } else {
        first_line
    };
    let title = truncate_chars(source, 120);
    if title.is_empty() {
        "Queued task".into()
    } else {
        title
    }
}

async fn decompose(config: &AppConfig, input: &DecomposeInput) -> Result<PlanDetails, String> {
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

/// Everything the planner needs, captured before a background push starts.
///
/// Snapshotting up front means messages typed while the planner runs cannot
/// change the chat that is being pushed.
struct PreparedPush {
    workspace: String,
    source_session_id: String,
    source_title: String,
    input: DecomposeInput,
    config: AppConfig,
}

fn prepare_push(
    state: &AppState,
    workspace: &Path,
    session_id: &str,
    text: &str,
) -> Result<PreparedPush, String> {
    let note = push_note(text).ok_or_else(|| "A queue push must start with /push.".to_string())?;
    let store = state.chat.store();
    let meta = store
        .session_meta(session_id)?
        .ok_or_else(|| "This chat no longer exists.".to_string())?;
    if Path::new(&meta.workspace) != workspace {
        return Err("This chat belongs to another workspace.".into());
    }
    if meta.turns == 0 {
        return Err("There is nothing to push yet; send a message first.".into());
    }
    if store.worktree(session_id)?.active.last().is_some() {
        return Err(
            "/push only works from the project checkout, not a chat worktree. Finish that work first."
                .into(),
        );
    }

    let config = state
        .config
        .lock()
        .map_err(|_| "Agent state is unavailable.".to_string())?
        .clone();
    let messages = store.context_snapshot(session_id)?.0;
    let snapshot = snapshot(&messages, transcript_budget(&config));
    let plan = store.latest_plan(session_id)?;
    if plan.is_none() && snapshot.assistant_messages == 0 {
        return Err("This chat has no plan or assistant reply to decompose yet.".into());
    }
    let tools_workspace = Workspace::new(&workspace.to_string_lossy())?;
    let documents = load_documents(&tools_workspace, note, &snapshot.last_assistant);
    let input = DecomposeInput {
        note: note.to_string(),
        plan,
        transcript: snapshot.transcript,
        documents,
    };
    Ok(PreparedPush {
        workspace: meta.workspace,
        source_session_id: meta.id,
        source_title: meta.title,
        input,
        config,
    })
}

async fn finish_push(state: &AppState, prepared: PreparedPush) -> Result<TaskView, String> {
    let store = state.chat.store();
    let details = decompose(&prepared.config, &prepared.input).await?;
    let id = state.next_id();
    let created_at = crate::store::now_ms();
    store.create_task(NewTask {
        id,
        workspace: prepared.workspace,
        source_session_id: Some(prepared.source_session_id),
        title: task_title(&details, &prepared.source_title),
        plan: details,
        created_at,
    })
}

/// Plan and store a pushed chat. Kept separate from the command so tests can
/// await the whole operation without the background event plumbing.
#[cfg(test)]
async fn push_task(
    state: &AppState,
    workspace: &Path,
    session_id: &str,
    text: &str,
) -> Result<TaskView, String> {
    state.chat.ensure_can_push(session_id)?;
    let prepared = prepare_push(state, workspace, session_id, text)?;
    finish_push(state, prepared).await
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PushFinished {
    session_id: String,
    task: Option<TaskView>,
    error: Option<String>,
    cancelled: bool,
}

fn emit_push_finished(app: &AppHandle, window: &str, payload: PushFinished) {
    let _ = app.emit_to(window, "queue://push", payload);
}

/// Releases the in-flight push slot even when preparation fails.
struct PushLease {
    state: SharedState,
    session_id: String,
    cancel: Cancel,
}

impl Drop for PushLease {
    fn drop(&mut self) {
        self.state.chat.finish_push(&self.session_id);
    }
}

#[tauri::command]
pub async fn task_push(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    session_id: String,
    text: String,
) -> Result<(), String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let state = state.inner().clone();
    let cancel = state.chat.begin_push(&session_id)?;
    let lease = PushLease {
        state: state.clone(),
        session_id: session_id.clone(),
        cancel,
    };
    let prepared = prepare_push(&state, &workspace, &session_id, &text)?;
    let window = window.label().to_string();
    tauri::async_runtime::spawn(async move {
        let result = tokio::select! {
            biased;
            _ = lease.cancel.cancelled() => None,
            result = finish_push(&state, prepared) => Some(result),
        };
        let cancelled = lease.cancel.is_cancelled();
        drop(lease);
        match result {
            Some(Ok(task)) => {
                emit_changed(&app, &window, &task.id);
                emit_push_finished(
                    &app,
                    &window,
                    PushFinished {
                        session_id,
                        task: Some(task),
                        error: None,
                        cancelled: false,
                    },
                );
            }
            Some(Err(error)) => emit_push_finished(
                &app,
                &window,
                PushFinished {
                    session_id,
                    task: None,
                    error: Some(error),
                    cancelled: false,
                },
            ),
            None => emit_push_finished(
                &app,
                &window,
                PushFinished {
                    session_id,
                    task: None,
                    error: None,
                    cancelled,
                },
            ),
        }
    });
    Ok(())
}

/// Stop the background planner for a pushed chat.
#[tauri::command]
pub fn task_push_cancel(state: State<'_, SharedState>, session_id: String) -> bool {
    state.chat.cancel_push(&session_id)
}

/// Every task in the current project workspace.
#[tauri::command]
pub fn task_list(
    window: WebviewWindow,
    state: State<'_, SharedState>,
) -> Result<Vec<TaskView>, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    state.chat.store().list_tasks(&workspace.to_string_lossy())
}

fn completed_task_branch(store: &Store, workspace: &Path, task_id: &str) -> Result<String, String> {
    let task = store
        .task(&workspace.to_string_lossy(), task_id)?
        .ok_or("Task not found in this workspace.")?;
    if task.status != TaskStatus::Done {
        return Err("Complete the task before merging it.".into());
    }
    task.branch
        .ok_or_else(|| "This task has no local branch.".into())
}

#[tauri::command]
pub(crate) async fn task_merge_targets(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<git::MergeTargets, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let source = completed_task_branch(state.chat.store(), &workspace, &task_id)?;
    tauri::async_runtime::spawn_blocking(move || git::merge_targets(&workspace, &source))
        .await
        .map_err(|error| format!("Could not load merge targets: {error}"))?
}

#[tauri::command]
pub(crate) async fn task_merge(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
    target_branch: String,
    project_has_unsaved_files: bool,
) -> Result<worktrees::TaskMerge, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let _operation = state.task_operations.lock(&task_id).await;
    let _mutation = worktrees::MUTATION.lock().await;
    let source = completed_task_branch(state.chat.store(), &workspace, &task_id)?;
    let project_block = if project_has_unsaved_files {
        Some("Save or close the edited file before merging into the checked-out branch.")
    } else if state.chat.window_busy(window.label()) {
        Some("Stop the running chat before merging into the checked-out branch.")
    } else {
        None
    };
    worktrees::merge_task_branch(
        &workspace,
        &source,
        &target_branch,
        &state.next_id(),
        project_block,
    )
    .await
}

/// Remove an idle task together with its worktree, local branch, and cards.
#[tauri::command]
pub async fn task_remove(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
    force: bool,
) -> Result<(), String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    remove_task_data(state.inner(), &workspace, &task_id, force).await?;
    emit_changed(&app, window.label(), &task_id);
    Ok(())
}

/// Delete the durable parts of a task after its checkout and branch are gone.
async fn remove_task_data(
    state: &AppState,
    workspace: &str,
    task_id: &str,
    force: bool,
) -> Result<(), String> {
    let _operation = state.task_operations.lock(task_id).await;
    let store = state.chat.store();
    let task = store
        .task(workspace, task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    if task.status == TaskStatus::Running {
        return Err("Stop the task before removing it.".into());
    }
    let card_sessions: Vec<String> = task
        .steps
        .iter()
        .filter_map(|step| step.session_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if card_sessions
        .iter()
        .any(|session_id| state.chat.has_live_run(session_id))
    {
        return Err("This task is still running. Stop it before removing it.".into());
    }
    if task.worktree_path.is_some()
        || task
            .branch
            .as_deref()
            .is_some_and(|branch| !branch.trim().is_empty())
    {
        worktrees::remove_task_worktree(
            store,
            Path::new(workspace),
            task.worktree_path.as_deref().map(Path::new),
            task.branch.as_deref(),
            task_id,
            &card_sessions,
            force,
        )
        .await?;
    }
    store.remove_task(workspace, task_id)
}

/// Result of starting a queued task: the refreshed task and its card session.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskExecution {
    task: TaskView,
    session_id: String,
}

/// Start or continue a queued task in an isolated worktree.
#[tauri::command]
pub async fn task_execute(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<TaskExecution, String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    execute_task(&app, state.inner(), window.label(), &workspace, &task_id).await
}

async fn execute_task(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    workspace: &str,
    task_id: &str,
) -> Result<TaskExecution, String> {
    let (previous, _operation) = claim_task_for_execution(state, workspace, task_id).await?;
    let result = start_next_card(app, state, window, task_id, previous, None)
        .await
        .and_then(|started| {
            started.ok_or_else(|| "This task was stopped before the card started.".into())
        });
    emit_changed(app, window, task_id);
    result
}

async fn claim_task_for_execution(
    state: &AppState,
    workspace: &str,
    task_id: &str,
) -> Result<(TaskStatus, OwnedMutexGuard<()>), String> {
    let operation = state.task_operations.lock(task_id).await;
    let store = state.chat.store();
    let task = store
        .task(workspace, task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    if !matches!(task.status, TaskStatus::Ready | TaskStatus::Paused) {
        return Err("Only ready or paused tasks can be executed.".into());
    }
    if task
        .steps
        .iter()
        .filter_map(|step| step.session_id.as_deref())
        .any(|session_id| state.chat.has_live_run(session_id))
    {
        return Err("The previous card run is still finishing. Try Continue again shortly.".into());
    }
    store.claim_task(workspace, task_id, crate::store::now_ms())?;
    Ok((task.status, operation))
}

pub(crate) async fn advance_card(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    task_id: &str,
    next: u64,
    attempt: u32,
) -> Result<(), String> {
    let _operation = state.task_operations.lock(task_id).await;
    start_next_card(
        app,
        state,
        window,
        task_id,
        TaskStatus::Running,
        Some((next, attempt)),
    )
    .await?;
    Ok(())
}

/// Start the first unfinished card of a running task.
///
/// `previous` is the state the task was claimed from, so a failure before the
/// worktree exists can restore it instead of leaving a paused task that never
/// started.
async fn start_next_card(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    task_id: &str,
    previous: TaskStatus,
    expected: Option<(u64, u32)>,
) -> Result<Option<TaskExecution>, String> {
    let store = state.chat.store();
    let Some(task) = store.task_by_id(task_id)? else {
        return Ok(None);
    };
    let next = first_unfinished(&task);
    if task.status != TaskStatus::Running {
        return Ok(None);
    }
    if expected.is_some() && next.map(|step| (step.number, step.attempt)) != expected {
        return Ok(None);
    }
    let Some(number) = next.map(|step| step.number) else {
        store.settle_task(task_id, TaskStatus::Done, None, crate::store::now_ms())?;
        emit_changed(app, window, task_id);
        return Err("Every card in this task is already done.".into());
    };
    match store.claim_step(task_id, number, crate::store::now_ms())? {
        crate::store::StepClaim::Started(_) => {}
        crate::store::StepClaim::AlreadyRunning(running) => {
            let task = store
                .task_by_id(task_id)?
                .ok_or_else(|| "This task no longer exists.".to_string())?;
            let session_id = task
                .steps
                .iter()
                .find(|step| step.number == running)
                .and_then(|step| step.session_id.clone());
            return match session_id {
                Some(session_id) => Ok(Some(TaskExecution { task, session_id })),
                None => {
                    Err("Another card is already starting. Wait for it to attach a session.".into())
                }
            };
        }
        crate::store::StepClaim::NotRunning => return Ok(None),
    }

    let task = store
        .task_by_id(task_id)?
        .ok_or_else(|| "This task no longer exists.".to_string())?;
    let step = task
        .steps
        .iter()
        .find(|step| step.number == number)
        .cloned()
        .ok_or_else(|| format!("Step {number} is not part of this task."))?;
    let workspace = store
        .task_workspace(task_id)?
        .ok_or_else(|| "This task no longer exists.".to_string())?;
    match start_card(app, state, window, &task, &step, &workspace).await {
        Ok(execution) => Ok(Some(execution)),
        Err(error) => {
            pause_failed_advance(store, task_id, number, previous, &error);
            emit_changed(app, window, task_id);
            Err(error)
        }
    }
}

async fn start_card(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    task: &TaskView,
    step: &TaskStepView,
    workspace: &str,
) -> Result<TaskExecution, String> {
    let store = state.chat.store();
    let (entry, created) = ensure_task_worktree(state, workspace, task).await?;
    let (session_id, directory, resume) =
        ensure_card_session(state, workspace, task, step, &entry, created).await?;
    let task = store
        .task_by_id(&task.id)?
        .ok_or_else(|| "This task no longer exists.".to_string())?;
    let step = task
        .steps
        .iter()
        .find(|candidate| candidate.number == step.number)
        .cloned()
        .ok_or_else(|| "The card disappeared before it could start.".to_string())?;
    if task.status != TaskStatus::Running || step.status != TaskStepStatus::Running {
        return Err("This task was stopped before the card started.".into());
    }
    let mut config = state
        .config
        .lock()
        .map_err(|_| "Agent state is unavailable.".to_string())?
        .clone();
    config.workspace = directory;
    let title = format!(
        "{} · {:02}/{:02} {}",
        task.title,
        step.number,
        task.steps.len(),
        step.title
    );
    let turn = NewUserTurn {
        message: json!({
            "role": "user",
            "content": card_brief(&task, &step, resume, &entry),
        }),
        display: Some(json!({
            "text": format!("Execute card {:02}: {}", step.number, step.title),
        })),
        title: (!resume).then_some(title),
    };
    let (cancel_handle, cancel) = crate::tools::CancelHandle::new();
    crate::chat::start_task_run(
        app,
        state,
        window,
        &session_id,
        config,
        turn,
        &task.id,
        step.number,
        None,
        cancel,
        cancel_handle,
    )?;
    Ok(TaskExecution { task, session_id })
}

/// Reuse the task's one worktree, or create and attach it on first execution.
async fn ensure_task_worktree(
    state: &SharedState,
    workspace: &str,
    task: &TaskView,
) -> Result<(Checkout, bool), String> {
    let store = state.chat.store();
    if let Some(path) = task.worktree_path.as_deref() {
        let attached = task
            .steps
            .iter()
            .filter_map(|step| step.session_id.as_deref())
            .find_map(|session_id| {
                store.worktree(session_id).ok().and_then(|checkout| {
                    checkout.active.into_iter().find(|entry| entry.path == path)
                })
            });
        let entry = match attached {
            Some(entry) => entry,
            None => {
                worktrees::checkout_at(
                    Path::new(workspace),
                    Path::new(path),
                    task.branch.as_deref(),
                )
                .await?
            }
        };
        worktrees::validate(&entry)
            .await
            .map_err(|error| format!("The task worktree is unavailable: {error}"))?;
        return Ok((entry, false));
    }

    let id = state.next_id();
    let generated = crate::chat::worktree::generated_name(state, &id);
    let (_handle, cancel) = crate::tools::CancelHandle::new();
    let entry = {
        let _mutation = worktrees::MUTATION.lock().await;
        worktrees::create(
            Path::new(workspace),
            WorktreeRequest::default(),
            &generated,
            &cancel,
            |_| {},
        )
        .await?
    };
    store.attach_task_worktree(
        &task.id,
        &entry.path,
        entry.branch.as_deref(),
        crate::store::now_ms(),
    )?;
    Ok((entry, true))
}

/// Lazily create the hidden chat for one card, or reuse its existing chat.
async fn ensure_card_session(
    state: &SharedState,
    workspace: &str,
    task: &TaskView,
    step: &TaskStepView,
    entry: &Checkout,
    created: bool,
) -> Result<(String, String, bool), String> {
    let store = state.chat.store();
    if let Some(session_id) = step.session_id.as_deref() {
        let checkout = store.worktree(session_id)?;
        if checkout.archived {
            return Err("This card's session is archived and cannot be continued.".into());
        }
        if checkout.restoring {
            return Err("This card's worktree has an incomplete restoration.".into());
        }
        let active = checkout
            .active
            .last()
            .filter(|active| active.path == entry.path)
            .ok_or_else(|| {
                "This card's session is attached to a different worktree.".to_string()
            })?;
        worktrees::validate(active).await?;
        return Ok((session_id.to_string(), entry.path.clone(), true));
    }

    let session_id = state.next_id();
    store.create_task_card_session(&session_id, workspace, crate::store::now_ms())?;
    let mut checkout = store.worktree(&session_id)?;
    // A worktree created by an earlier attempt may not have a card session
    // yet. The first session to attach it owns the `created` marker.
    let created = created || !task.steps.iter().any(|step| step.session_id.is_some());
    crate::chat::worktree::save_entry(store, &session_id, &mut checkout, entry.clone(), created)?;
    store.set_step_session(&task.id, step.number, &session_id)?;
    Ok((session_id, entry.path.clone(), false))
}

/// Fail the claimed card and settle the task without ever leaving it running.
fn pause_failed_advance(
    store: &crate::store::Store,
    task_id: &str,
    step: u64,
    previous: TaskStatus,
    error: &str,
) {
    let now = crate::store::now_ms();
    let current = match store.task_by_id(task_id) {
        Ok(Some(task)) if task.status == TaskStatus::Running => task,
        _ => return,
    };
    if let Err(failure) = store.fail_task_step(task_id, step, Some(error), now) {
        crate::shared::log::key(format_args!(
            "[oaklet] could not fail task {task_id} step {step}: {failure}"
        ));
    }
    let result = if current.worktree_path.is_some() {
        store.settle_task(task_id, TaskStatus::Paused, Some(error), now)
    } else {
        store.restore_task(task_id, previous, Some(error), now)
    };
    if let Err(failure) = result {
        crate::shared::log::key(format_args!(
            "[oaklet] could not settle task {task_id} after a card failed to start: {failure}"
        ));
    }
}

/// Stop a running task, including when it is between card runs.
#[tauri::command]
pub fn task_stop(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<TaskView, String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    let task = crate::chat::stop_task_now(state.inner(), window.label(), &workspace, &task_id)?;
    emit_changed(&app, window.label(), &task_id);
    Ok(task)
}

/// The patch one finished card committed, for the Queue card view.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskStepDiff {
    pub patch: String,
    pub truncated: bool,
}

#[tauri::command]
pub async fn task_step_diff(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
    step: u64,
) -> Result<TaskStepDiff, String> {
    let workspace = workspace_for_window(&state, window.label())?
        .to_string_lossy()
        .into_owned();
    let store = state.chat.store().clone();
    let Some((path, sha)) = task_step_commit(&store, &workspace, &task_id, step)? else {
        return Ok(TaskStepDiff::default());
    };
    let diff = tauri::async_runtime::spawn_blocking(move || {
        crate::workspace::git::diff_commit(Path::new(&path), &sha)
    })
    .await
    .map_err(|error| format!("Could not read the card diff: {error}"))??;
    Ok(TaskStepDiff {
        patch: diff.patch,
        truncated: diff.truncated,
    })
}

/// Resolve the worktree and commit that one card's diff should come from.
fn task_step_commit(
    store: &Store,
    workspace: &str,
    task_id: &str,
    step: u64,
) -> Result<Option<(String, String)>, String> {
    let task = store
        .task(workspace, task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    let card = task
        .steps
        .iter()
        .find(|card| card.number == step)
        .ok_or_else(|| format!("Step {step} is not part of this task."))?;
    let Some(sha) = card.commit_sha.clone() else {
        return Ok(None);
    };
    let path = task
        .worktree_path
        .clone()
        .ok_or_else(|| "This task has no worktree to read the diff from.".to_string())?;
    Ok(Some((path, sha)))
}

pub(crate) fn first_unfinished(task: &TaskView) -> Option<&TaskStepView> {
    task.steps
        .iter()
        .find(|step| step.status != TaskStepStatus::Done)
}

const MAX_BRIEF_CHARS: usize = 8_000;
const MAX_SUMMARY_CHARS: usize = 400;

/// The self-contained brief for one card: the plan, prior handoffs, and the
/// current worktree state. It deliberately carries no earlier transcript.
fn card_brief(
    task: &TaskView,
    current: &TaskStepView,
    resume: bool,
    worktree: &Checkout,
) -> String {
    let mut brief = render_card_brief(task, current, resume, worktree, MAX_SUMMARY_CHARS);
    if brief.chars().count() > MAX_BRIEF_CHARS {
        brief = render_card_brief(task, current, resume, worktree, 200);
    }
    if brief.chars().count() > MAX_BRIEF_CHARS {
        brief = render_card_brief(task, current, resume, worktree, 80);
    }
    truncate_chars(&brief, MAX_BRIEF_CHARS)
}

fn render_card_brief(
    task: &TaskView,
    current: &TaskStepView,
    resume: bool,
    worktree: &Checkout,
    summary_limit: usize,
) -> String {
    let mut brief = String::new();
    brief.push_str("You are executing one card in a queued task. Work only on the current card and leave later and completed cards untouched.\n\n");
    brief.push_str(&format!(
        "Task: {}\nObjective: {}\nChanges: {}\n\n",
        task.title, task.objective, task.changes
    ));
    brief.push_str(&format!(
        "\nCurrent card {:02}: {}\n  Outcome: {}\n",
        current.number, current.title, current.outcome
    ));
    if !current.files.is_empty() {
        brief.push_str(&format!("  Files: {}\n", current.files.join(", ")));
    }
    if !current.depends_on.is_empty() {
        brief.push_str(&format!(
            "  Depends on: {}\n",
            current
                .depends_on
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    brief.push_str(&format!("  Verification: {}\n", current.verification));
    brief.push_str(&format!("  Attempt: {}\n", current.attempt.max(1)));
    if let Some(note) = current.note.as_deref().filter(|note| !note.is_empty()) {
        brief.push_str(&format!("  Previous note: {note}\n"));
    }
    if resume {
        brief.push_str("  This is a retry of the same card. Inspect existing changes first and leave completed cards untouched.\n");
    }

    brief.push_str("\nWorktree: ");
    match task.branch.as_deref().or(worktree.branch.as_deref()) {
        Some(branch) => brief.push_str(&format!("branch {branch}")),
        None => brief.push_str("unknown branch"),
    }
    if let Some(base) = worktree.base_commit.as_deref() {
        brief.push_str(&format!(", base {}", short_sha(base)));
    }
    brief.push('\n');

    let path = Path::new(&worktree.path);
    match crate::workspace::git::log_oneline(path, worktree.base_commit.as_deref(), 20) {
        Ok(commits) if !commits.is_empty() => {
            brief.push_str("Recent commits:\n");
            for commit in commits {
                brief.push_str(&format!("  {commit}\n"));
            }
        }
        Ok(_) => {}
        Err(error) => brief.push_str(&format!("Recent commits: unavailable ({error})\n")),
    }
    match crate::workspace::git::status_porcelain(path) {
        Ok(status) if status.is_empty() => brief.push_str("Worktree status: clean\n"),
        Ok(status) => {
            brief.push_str("Worktree status:\n");
            for line in status.lines().take(30) {
                brief.push_str(&format!("  {line}\n"));
            }
        }
        Err(error) => brief.push_str(&format!("Worktree status: unavailable ({error})\n")),
    }

    brief.push_str(
        "\nRules:\n\
         - Work only on the current card. Leave later and completed cards untouched.\n\
         - Call task_step(started) before working. Once verification passes, call task_step(done, summary=..., commit_subject=...).\n\
         - Use summary to explain what changed, how you verified it, and what the next card needs to know. Keep it within 800 characters.\n\
         - Use commit_subject to describe the feature or fix delivered by this card in one line. Follow the repository's commit conventions and keep it within 100 characters. Omit the task title, step number, and verification details.\n\
         - Handle and verify every Card steer before completing the card. In steer_results, report how you handled and verified each steer by number. If any cannot be completed, call task_step(failed, note).\n\
         - done automatically stages and commits the current worktree. Do not run git commit yourself.\n\
         - End the turn after done. The next card starts automatically.\n\
         - If this is the final card, summarize the whole task in one paragraph after done.\n\
         - Make all changes in the current worktree. Do not create or switch worktrees.\n\
         - If the card requires an architecture change or the plan has a problem, call task_step(failed, note), stop, and explain the blocker.\n",
    );
    brief.push_str(&format!("\nPlan ({} cards):\n", task.steps.len()));
    for step in &task.steps {
        let marker = if step.number == current.number {
            " [current]"
        } else if step.status == TaskStepStatus::Done {
            " [done]"
        } else {
            ""
        };
        brief.push_str(&format!("{:02}{marker} {}\n", step.number, step.title));
        if step.status == TaskStepStatus::Done {
            let summary = step
                .summary
                .as_deref()
                .map(str::trim)
                .filter(|summary| !summary.is_empty())
                .map(|summary| truncate_chars(summary, summary_limit))
                .unwrap_or_else(|| step.title.clone());
            let commit = step
                .commit_sha
                .as_deref()
                .map(|sha| format!(" (commit {})", short_sha(sha)))
                .unwrap_or_default();
            brief.push_str(&format!("    — {summary}{commit}\n"));
        }
    }
    brief
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// Tell one window that a task row or its step board changed.
pub(crate) fn emit_changed(app: &AppHandle, window: &str, task_id: &str) {
    let _ = app.emit_to(window, "queue://changed", json!({ "taskId": task_id }));
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::app::config::ProxyMode;
    use crate::store::{EventPayload, NewUserTurn, RunEnd, RunUsage};
    use crate::tools::test_support::temp_root;
    use crate::workspace::worktrees::{Checkout, SessionWorktree};

    fn server(response_body: &str) -> (String, Arc<Mutex<String>>, std::thread::JoinHandle<()>) {
        let response_body = response_body.to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(String::new()));
        let seen_by_server = seen.clone();
        let handle = std::thread::spawn(move || {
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
                        *seen_by_server.lock().unwrap() =
                            String::from_utf8_lossy(&raw).into_owned();
                        break;
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        (format!("http://{address}"), seen, handle)
    }

    fn planner_response(content: &str) -> String {
        json!({
            "choices": [{
                "message": {
                    "content": [{ "type": "text", "text": content }]
                }
            }]
        })
        .to_string()
    }

    fn plan_body() -> String {
        json!({
            "objective": "Implement the Queue view",
            "changes": "Add the queue page and its task list.",
            "steps": [
                {
                    "title": "Add the view",
                    "outcome": "The queue page renders.",
                    "files": ["src/queue/Queue.tsx"],
                    "verification": "pnpm test"
                },
                {
                    "title": "Add the board",
                    "outcome": "Steps appear as cards.",
                    "dependsOn": [0],
                    "verification": "pnpm test"
                }
            ],
            "risks": ["The board may grow large."],
            "questions": []
        })
        .to_string()
    }

    fn config(base_url: String) -> AppConfig {
        AppConfig {
            base_url,
            api_key: "secret".into(),
            model: "planner".into(),
            proxy_mode: ProxyMode::Direct,
            context_window: 64_000,
            ..Default::default()
        }
    }

    fn seed_chat(store: &crate::store::Store, workspace: &str) {
        store.create_session("s", workspace, 1).unwrap();
        let turn = NewUserTurn {
            message: json!({ "role": "user", "content": "Plan a queue view" }),
            display: None,
            title: Some("Plan a queue view".into()),
        };
        store.begin_run("s", "r", &turn, 2).unwrap();
        store
            .finish_run(&RunEnd {
                session_id: "s".into(),
                run_id: "r".into(),
                start_seq: 1,
                status: "done",
                finished_at: 3,
                appended: vec![EventPayload::Message {
                    message: json!({
                        "role": "assistant",
                        "content": "The plan is in docs/queue.md and the board should be read-only."
                    }),
                    display: Some(json!({ "runId": "r" })),
                }],
                compaction: None,
                context: None,
                usage: RunUsage::default(),
                error: None,
            })
            .unwrap();
    }

    fn initialized_repository(root: &Path) {
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        std::fs::write(root.join("tracked.txt"), "initial\n").unwrap();
        crate::workspace::git::commit_all(root, "Initial").unwrap();
    }

    fn branch_present(root: &Path, branch: &str) -> bool {
        std::process::Command::new("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn only_a_leading_push_command_supplies_a_note() {
        assert_eq!(push_note("/push"), Some(""));
        assert_eq!(push_note("/PUSH note"), Some("note"));
        assert_eq!(push_note("/push\nnote"), Some("note"));
        assert_eq!(
            push_note("  /push focus on the board"),
            Some("focus on the board")
        );
        assert_eq!(push_note("/pushy"), None);
        assert_eq!(push_note("/push,"), None);
        assert_eq!(push_note("please /push this"), None);
        assert_eq!(push_note("explain /push"), None);
    }

    #[test]
    fn snapshots_only_user_and_assistant_text_within_budget() {
        let messages = vec![
            json!({ "role": "system", "content": "system" }),
            json!({ "role": "user", "content": "first" }),
            json!({
                "role": "assistant",
                "content": [
                    { "type": "text", "text": "answer" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } }
                ]
            }),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{ "id": "t", "type": "function", "function": { "name": "read" } }]
            }),
        ];
        let snapshot = snapshot(&messages, 10_000);
        assert_eq!(snapshot.assistant_messages, 1);
        assert_eq!(snapshot.last_assistant, "answer");
        assert!(snapshot.transcript.contains("User: first"));
        assert!(snapshot.transcript.contains("Assistant: answer"));
        assert!(!snapshot.transcript.contains("data:image"));
        assert!(!snapshot.transcript.contains("system"));
    }

    #[test]
    fn snapshot_keeps_the_newest_messages_and_truncates_long_ones() {
        let messages = vec![
            json!({ "role": "user", "content": "old".repeat(100) }),
            json!({ "role": "assistant", "content": "middle".repeat(100) }),
            json!({ "role": "user", "content": "newest" }),
        ];
        let bounded = snapshot(&messages, 300);
        assert!(bounded.transcript.starts_with(TRUNCATED_HEADER));
        assert!(bounded.transcript.contains("newest"));
        assert!(!bounded.transcript.contains("oldoldold"));

        let long = "x".repeat(MAX_MESSAGE_CHARS + 50);
        let bounded = snapshot(&[json!({ "role": "assistant", "content": long })], 20_000);
        assert_eq!(
            bounded.transcript.chars().count(),
            "Assistant: ".len() + MAX_MESSAGE_CHARS
        );
        assert!(bounded.transcript.ends_with('…'));
    }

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

    #[test]
    fn extracts_and_reads_only_workspace_markdown_documents() {
        let root = temp_root("queue-documents");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/plan.md"), "plan body").unwrap();
        std::fs::write(root.join("docs/notes.md"), "notes body").unwrap();
        std::fs::write(root.join("docs/third.md"), "third body").unwrap();
        std::fs::write(root.join("docs/fourth.md"), "fourth body").unwrap();
        std::fs::write(
            root.join("docs/big.md"),
            "x".repeat(MAX_DOCUMENT_BYTES + 10),
        )
        .unwrap();
        let outside = temp_root("queue-documents-outside");
        std::fs::write(outside.join("escape.md"), "outside").unwrap();
        let workspace = Workspace::new(root.to_str().unwrap()).unwrap();

        assert_eq!(
            markdown_paths(
                "Read `docs/plan.md`, [notes](docs/notes.md), https://x/a.md, ../escape.md, readme.md.bak."
            ),
            ["docs/plan.md", "docs/notes.md", "../escape.md"]
        );
        let documents = load_documents(
            &workspace,
            "docs/plan.md docs/notes.md ../escape.md",
            "docs/third.md docs/fourth.md",
        );
        assert_eq!(documents.len(), MAX_DOCUMENTS);
        assert_eq!(documents[0].0, "docs/plan.md");
        assert_eq!(documents[0].1, "plan body");
        assert!(documents.iter().all(|(path, _)| path != "../escape.md"));

        let big = load_documents(&workspace, "docs/big.md", "");
        assert_eq!(big[0].1.len(), MAX_DOCUMENT_BYTES);
        assert!(load_documents(&workspace, "../escape.md", "").is_empty());

        std::fs::remove_dir_all(root).ok();
        std::fs::remove_dir_all(outside).ok();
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

    #[tokio::test]
    async fn push_creates_a_ready_task_without_a_worktree() {
        let mut plan: Value = serde_json::from_str(&plan_body()).unwrap();
        plan["steps"]
            .as_array_mut()
            .unwrap()
            .extend((3..=21).map(|number| {
                json!({
                    "title": format!("Add queue view {number}"),
                    "outcome": "The view renders.",
                    "dependsOn": [number - 2],
                    "verification": "pnpm test"
                })
            }));
        let response = planner_response(&plan.to_string());
        let (base_url, seen, handle) = server(&response);
        let (state, store, root) = crate::chat::test_support::state(config(base_url));
        let workspace = root.to_string_lossy().into_owned();
        seed_chat(&store, &workspace);

        let task = push_task(
            state.as_ref(),
            Path::new(&workspace),
            "s",
            "/push focus on the board",
        )
        .await
        .unwrap();
        assert_eq!(task.status, crate::store::TaskStatus::Ready);
        assert_eq!(task.title, "Implement the Queue view");
        assert_eq!(task.source_session_id.as_deref(), Some("s"));
        assert_eq!(task.steps.len(), 21);
        assert_eq!(task.steps[20].depends_on, vec![20]);
        assert_eq!(task.steps[0].status, crate::store::TaskStepStatus::Pending);
        assert!(store.worktree("s").unwrap().active.is_empty());
        assert_eq!(
            store.task(&workspace, &task.id).unwrap().unwrap().status,
            crate::store::TaskStatus::Ready
        );

        let request = seen.lock().unwrap().clone();
        let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert!(
            body["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("# Conversation")
        );
        handle.join().unwrap();

        drop(store);
        drop(state);
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn push_uses_the_latest_plan_even_without_an_assistant_reply() {
        let response = planner_response(&plan_body());
        let (base_url, seen, handle) = server(&response);
        let (state, store, root) = crate::chat::test_support::state(config(base_url));
        let workspace = root.to_string_lossy().into_owned();
        store.create_session("s", &workspace, 1).unwrap();
        let turn = NewUserTurn {
            message: json!({ "role": "user", "content": "Plan it" }),
            display: None,
            title: Some("Plan it".into()),
        };
        store.begin_run("s", "r", &turn, 2).unwrap();
        store
            .finish_run(&RunEnd {
                session_id: "s".into(),
                run_id: "r".into(),
                start_seq: 1,
                status: "done",
                finished_at: 3,
                appended: vec![EventPayload::Plan {
                    version: 1,
                    status: crate::store::PlanStatus::Pending,
                    steps: "1. Preserve the plan order".into(),
                    details: Some(Box::new(PlanDetails {
                        objective: "Ship the queue".into(),
                        changes: "Keep the discussion order".into(),
                        steps: vec![PlanStep {
                            title: "Keep it".into(),
                            outcome: "The plan survives".into(),
                            files: Vec::new(),
                            components: Vec::new(),
                            depends_on: Vec::new(),
                            verification: "cargo test".into(),
                        }],
                        risks: Vec::new(),
                        questions: Vec::new(),
                    })),
                    validation: None,
                }],
                compaction: None,
                context: None,
                usage: RunUsage::default(),
                error: None,
            })
            .unwrap();

        let task = push_task(state.as_ref(), Path::new(&workspace), "s", "/push")
            .await
            .unwrap();
        assert_eq!(task.status, crate::store::TaskStatus::Ready);
        let request = seen.lock().unwrap().clone();
        let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let prompt = body["messages"][1]["content"].as_str().unwrap();
        assert!(prompt.contains("# Latest plan"), "{prompt}");
        assert!(prompt.contains("1. Preserve the plan order"), "{prompt}");
        assert!(prompt.contains("Ship the queue"), "{prompt}");
        handle.join().unwrap();

        drop(store);
        drop(state);
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn push_rejects_empty_chats_and_active_worktrees() {
        let (state, store, root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = root.to_string_lossy().into_owned();
        store.create_session("empty", &workspace, 1).unwrap();
        let error = push_task(state.as_ref(), Path::new(&workspace), "empty", "/push")
            .await
            .unwrap_err();
        assert!(error.contains("nothing to push"), "{error}");

        store.create_session("user-only", &workspace, 1).unwrap();
        let turn = NewUserTurn {
            message: json!({ "role": "user", "content": "Just a question" }),
            display: None,
            title: Some("Just a question".into()),
        };
        store.begin_run("user-only", "r2", &turn, 2).unwrap();
        store
            .finish_run(&RunEnd {
                session_id: "user-only".into(),
                run_id: "r2".into(),
                start_seq: 1,
                status: "done",
                finished_at: 3,
                appended: Vec::new(),
                compaction: None,
                context: None,
                usage: RunUsage::default(),
                error: None,
            })
            .unwrap();
        let error = push_task(state.as_ref(), Path::new(&workspace), "user-only", "/push")
            .await
            .unwrap_err();
        assert!(error.contains("no plan or assistant"), "{error}");

        seed_chat(&store, &workspace);
        store
            .save_worktree(
                "s",
                &SessionWorktree {
                    active: vec![Checkout {
                        path: root.join("worktree").to_string_lossy().into_owned(),
                        source: workspace.clone(),
                        common_dir: root.join(".git").to_string_lossy().into_owned(),
                        branch: Some("oaklet-test".into()),
                        base_commit: None,
                    }],
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        let error = push_task(state.as_ref(), Path::new(&workspace), "s", "/push")
            .await
            .unwrap_err();
        assert!(error.contains("project checkout"), "{error}");

        drop(store);
        drop(state);
        std::fs::remove_dir_all(&root).ok();
    }

    fn head_sha(root: &Path) -> String {
        let output = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn two_card_plan() -> PlanDetails {
        PlanDetails {
            objective: "Ship it".into(),
            changes: "Add the queue".into(),
            steps: vec![
                PlanStep {
                    title: "First".into(),
                    outcome: "First works".into(),
                    files: vec!["src/first.rs".into()],
                    components: Vec::new(),
                    depends_on: Vec::new(),
                    verification: "cargo test".into(),
                },
                PlanStep {
                    title: "Second".into(),
                    outcome: "Second works".into(),
                    files: vec!["src/second.rs".into()],
                    components: Vec::new(),
                    depends_on: vec![1],
                    verification: "pnpm test".into(),
                },
            ],
            risks: Vec::new(),
            questions: Vec::new(),
        }
    }

    #[test]
    fn card_brief_describes_only_the_current_card_and_prior_handoffs() {
        let root = temp_root("task-card-brief");
        initialized_repository(&root);
        let base = head_sha(&root);
        let store = crate::store::Store::in_memory().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: root.to_string_lossy().into_owned(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store
            .claim_task(&root.to_string_lossy(), &task.id, 2)
            .unwrap();
        store.claim_step(&task.id, 1, 3).unwrap();
        store
            .finish_task_step(
                &task.id,
                1,
                Some("abcdef0123456789"),
                None,
                "The first card changed the store.",
                4,
            )
            .unwrap();
        store.claim_step(&task.id, 2, 5).unwrap();
        store
            .fail_task_step(&task.id, 2, Some("Compiler failed"), 6)
            .unwrap();
        store.claim_step(&task.id, 2, 7).unwrap();
        store
            .fail_task_step(&task.id, 2, Some("Compiler failed again"), 8)
            .unwrap();
        let task = store.task_by_id(&task.id).unwrap().unwrap();
        let checkout = Checkout {
            path: root.to_string_lossy().into_owned(),
            source: root.to_string_lossy().into_owned(),
            common_dir: root.join(".git").to_string_lossy().into_owned(),
            branch: Some("main".into()),
            base_commit: Some(base),
        };
        let brief = card_brief(&task, &task.steps[1], true, &checkout);

        assert!(brief.contains("02 [current] Second"), "{brief}");
        assert!(brief.contains("Outcome: Second works"), "{brief}");
        assert!(brief.contains("Files: src/second.rs"), "{brief}");
        assert!(brief.contains("Depends on: 1"), "{brief}");
        assert!(brief.contains("Verification: pnpm test"), "{brief}");
        assert!(
            brief.contains("The first card changed the store."),
            "{brief}"
        );
        assert!(brief.contains("(commit abcdef0)"), "{brief}");
        assert!(brief.contains("Attempt: 2"), "{brief}");
        assert!(
            brief.contains("Previous note: Compiler failed again"),
            "{brief}"
        );
        assert!(!brief.contains("Outcome: First works"), "{brief}");
        assert!(brief.contains("commit_subject=..."), "{brief}");
        assert!(brief.contains("Do not run git commit yourself"), "{brief}");

        let mut task = task;
        let template = task.steps[1].clone();
        let title = "An implementation step ".repeat(12);
        task.steps.extend((3..=40).map(|number| TaskStepView {
            number,
            title: format!("{title}{number}"),
            ..template.clone()
        }));
        let brief = card_brief(&task, &task.steps[1], true, &checkout);
        assert!(brief.ends_with('…'));
        assert!(brief.contains("Verification: pnpm test"));
        assert!(brief.contains("commit_subject=..."));
        assert!(brief.contains("The first card changed the store."));
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn card_brief_falls_back_to_the_title_for_a_done_card_without_a_summary() {
        let root = temp_root("task-card-brief-legacy");
        initialized_repository(&root);
        let store = crate::store::Store::in_memory().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: root.to_string_lossy().into_owned(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store
            .claim_task(&root.to_string_lossy(), &task.id, 2)
            .unwrap();
        store.claim_step(&task.id, 1, 3).unwrap();
        store
            .finish_task_step(&task.id, 1, Some("abcdef0123456789"), None, "First done", 4)
            .unwrap();
        let mut task = store.task_by_id(&task.id).unwrap().unwrap();
        task.steps[0].summary = None;
        let checkout = Checkout {
            path: root.to_string_lossy().into_owned(),
            source: root.to_string_lossy().into_owned(),
            common_dir: root.join(".git").to_string_lossy().into_owned(),
            branch: Some("main".into()),
            base_commit: None,
        };
        let brief = card_brief(&task, &task.steps[1], false, &checkout);
        assert!(brief.contains("01 [done] First"), "{brief}");
        assert!(brief.contains("— First (commit abcdef0)"), "{brief}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn card_sessions_only_accept_input_while_their_card_runs() {
        let store = crate::store::Store::in_memory().unwrap();
        store.create_session("chat", "/tmp/a", 1).unwrap();
        store.create_task_card_session("card", "/tmp/a", 2).unwrap();
        store
            .create_task_card_session("orphan", "/tmp/a", 3)
            .unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: "/tmp/a".into(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 4,
            })
            .unwrap();
        store.claim_task("/tmp/a", &task.id, 5).unwrap();
        store.claim_step(&task.id, 1, 6).unwrap();
        store.set_step_session(&task.id, 1, "card").unwrap();

        assert_eq!(
            store.task_card_session("card").unwrap().unwrap().id,
            task.id
        );
        assert!(guard_card_send(&store, "card", "keep going", true).is_ok());
        // Ordinary chats keep their existing behavior.
        assert!(guard_card_send(&store, "chat", "hello", false).is_ok());

        let error = guard_card_send(&store, "card", "keep going", false).unwrap_err();
        assert!(error.contains("finished"), "{error}");
        let error = guard_card_send(&store, "card", "/push", true).unwrap_err();
        assert!(error.contains("cannot push"), "{error}");
        let error = guard_card_send(&store, "orphan", "hello", true).unwrap_err();
        assert!(error.contains("finished"), "{error}");

        store
            .finish_task_step(&task.id, 1, None, None, "First done", 7)
            .unwrap();
        let error = guard_card_send(&store, "card", "keep going", true).unwrap_err();
        assert!(error.contains("finished"), "{error}");

        store.start_task_step(&task.id, 1, None, 8).unwrap();
        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 9)
            .unwrap();
        let error = guard_card_send(&store, "card", "keep going", true).unwrap_err();
        assert!(error.contains("finished"), "{error}");

        let error =
            guard_card_command(&store, "card", "Card sessions cannot do that.").unwrap_err();
        assert!(error.contains("cannot do that"), "{error}");
        assert!(guard_card_command(&store, "chat", "Card sessions cannot do that.").is_ok());
    }

    #[test]
    fn card_diff_resolves_only_committed_steps() {
        let root = temp_root("task-card-diff");
        initialized_repository(&root);
        let workspace = root.to_string_lossy().into_owned();
        let store = crate::store::Store::in_memory().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace, &task.id, 2).unwrap();
        store
            .attach_task_worktree(&task.id, &workspace, Some("main"), 3)
            .unwrap();
        store.claim_step(&task.id, 1, 4).unwrap();
        std::fs::write(root.join("card.txt"), "card\n").unwrap();
        let sha = crate::workspace::git::commit_all(&root, "Card")
            .unwrap()
            .unwrap();
        store
            .finish_task_step(&task.id, 1, Some(&sha), None, "Added the card.", 5)
            .unwrap();

        assert_eq!(
            task_step_commit(&store, &workspace, &task.id, 1).unwrap(),
            Some((workspace.clone(), sha))
        );
        assert_eq!(
            task_step_commit(&store, &workspace, &task.id, 2).unwrap(),
            None
        );
        assert!(task_step_commit(&store, &workspace, "missing", 1).is_err());
        assert!(task_step_commit(&store, &workspace, &task.id, 9).is_err());
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn execution_reuses_the_worktree_and_card_session_after_a_pause() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = temp_root("task-execution-reuse");
        initialized_repository(&workspace);
        let workspace_string = workspace.to_string_lossy().into_owned();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace_string.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 10).unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        assert_eq!(
            store.claim_step(&task.id, 1, 11).unwrap(),
            crate::store::StepClaim::Started(1)
        );
        let (entry, created) = ensure_task_worktree(&state, &workspace_string, &claimed)
            .await
            .unwrap();
        assert!(created);
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (session_id, path, resume) = ensure_card_session(
            &state,
            &workspace_string,
            &claimed,
            &claimed.steps[0],
            &entry,
            created,
        )
        .await
        .unwrap();
        assert!(!resume);
        assert!(Path::new(&path).is_dir(), "the task worktree was created");
        let attached = store.task_by_id(&task.id).unwrap().unwrap();
        assert_eq!(
            attached.steps[0].session_id.as_deref(),
            Some(session_id.as_str())
        );
        assert_eq!(attached.worktree_path.as_deref(), Some(path.as_str()));
        assert!(attached.branch.is_some());
        let checkout = store.worktree(&session_id).unwrap();
        assert_eq!(
            checkout.active.last().map(|entry| entry.path.as_str()),
            Some(path.as_str())
        );
        assert_eq!(checkout.created.len(), 1);

        store
            .fail_task_step(&task.id, 1, Some("Tests failed"), 15)
            .unwrap();
        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 20)
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 30).unwrap();
        assert_eq!(
            store.claim_step(&task.id, 1, 31).unwrap(),
            crate::store::StepClaim::Started(2)
        );
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (entry, created) = ensure_task_worktree(&state, &workspace_string, &claimed)
            .await
            .unwrap();
        assert!(!created);
        let (resumed_session, resumed_path, resume) = ensure_card_session(
            &state,
            &workspace_string,
            &claimed,
            &claimed.steps[0],
            &entry,
            created,
        )
        .await
        .unwrap();
        assert!(resume);
        assert_eq!(resumed_session, session_id);
        assert_eq!(resumed_path, path);
        assert_eq!(claimed.steps[0].attempt, 2);
        let checkout = store.worktree(&session_id).unwrap();
        assert_eq!(checkout.created.len(), 1, "no second worktree was created");
        assert_eq!(checkout.active.len(), 1);

        drop(store);
        drop(state);
        std::fs::remove_dir_all(workspace).ok();
        std::fs::remove_dir_all(state_root).ok();
    }

    #[tokio::test]
    async fn two_cards_share_the_worktree_but_get_different_sessions() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = temp_root("task-two-cards");
        initialized_repository(&workspace);
        let workspace_string = workspace.to_string_lossy().into_owned();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace_string.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 10).unwrap();
        store.claim_step(&task.id, 1, 11).unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        let (first_entry, created) = ensure_task_worktree(&state, &workspace_string, &task_view)
            .await
            .unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        let (first_session, first_path, _) = ensure_card_session(
            &state,
            &workspace_string,
            &task_view,
            &task_view.steps[0],
            &first_entry,
            created,
        )
        .await
        .unwrap();
        store
            .finish_task_step(&task.id, 1, None, None, "first done", 12)
            .unwrap();

        store.claim_step(&task.id, 2, 13).unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        assert_eq!(task_view.current_step, Some(2));
        let (second_entry, created) = ensure_task_worktree(&state, &workspace_string, &task_view)
            .await
            .unwrap();
        let task_view = store.task_by_id(&task.id).unwrap().unwrap();
        let (second_session, second_path, _) = ensure_card_session(
            &state,
            &workspace_string,
            &task_view,
            &task_view.steps[1],
            &second_entry,
            created,
        )
        .await
        .unwrap();
        assert_eq!(first_path, second_path);
        assert_ne!(first_session, second_session);
        assert!(!created, "the second card must not create a worktree");
        let second_checkout = store.worktree(&second_session).unwrap();
        assert!(second_checkout.created.is_empty());
        assert_eq!(second_checkout.active.len(), 1);

        drop(store);
        drop(state);
        std::fs::remove_dir_all(workspace).ok();
        std::fs::remove_dir_all(state_root).ok();
    }

    #[test]
    fn stopping_an_idle_task_settles_it_without_a_live_run() {
        let (state, store, root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = root.to_string_lossy().into_owned();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace, &task.id, 2).unwrap();
        store.claim_step(&task.id, 1, 3).unwrap();
        store
            .finish_task_step(&task.id, 1, None, None, "first done", 4)
            .unwrap();
        store.claim_step(&task.id, 2, 5).unwrap();
        store
            .attach_task_worktree(&task.id, &workspace, Some("oaklet-task"), 6)
            .unwrap();
        let stopped = crate::chat::stop_task_now(&state, "main", &workspace, &task.id).unwrap();
        assert_eq!(stopped.status, TaskStatus::Paused);
        assert_eq!(stopped.error.as_deref(), Some("Stopped."));
        assert_eq!(stopped.steps[0].status, TaskStepStatus::Done);
        assert_eq!(stopped.steps[1].status, TaskStepStatus::Failed);
        assert_eq!(stopped.steps[1].note.as_deref(), Some("Stopped."));

        drop(store);
        drop(state);
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn removing_a_task_deletes_its_cards_worktree_and_branch() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = temp_root("task-remove");
        initialized_repository(&workspace);
        let workspace_string = workspace.to_string_lossy().into_owned();
        store
            .create_session("source", &workspace_string, 1)
            .unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace_string.clone(),
                source_session_id: Some("source".into()),
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 2,
            })
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 3).unwrap();
        store.claim_step(&task.id, 1, 3).unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (entry, created) = ensure_task_worktree(&state, &workspace_string, &claimed)
            .await
            .unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (card, path, _) = ensure_card_session(
            &state,
            &workspace_string,
            &claimed,
            &claimed.steps[0],
            &entry,
            created,
        )
        .await
        .unwrap();
        store
            .finish_task_step(&task.id, 1, None, None, "The first card is done.", 4)
            .unwrap();
        store
            .settle_task(&task.id, TaskStatus::Done, None, 5)
            .unwrap();
        let branch = entry.branch.clone().unwrap();
        assert!(branch_present(&workspace, &branch));
        assert_eq!(path, entry.path);

        remove_task_data(&state, &workspace_string, &task.id, false)
            .await
            .unwrap();

        assert!(store.task(&workspace_string, &task.id).unwrap().is_none());
        assert!(store.session_kind(&card).unwrap().is_none());
        assert_eq!(
            store.session_kind("source").unwrap(),
            Some(SessionKind::Chat)
        );
        assert!(!Path::new(&entry.path).exists());
        assert!(!branch_present(&workspace, &branch));

        let error = remove_task_data(&state, &workspace_string, &task.id, false)
            .await
            .unwrap_err();
        assert!(error.contains("not found"), "{error}");

        drop(store);
        drop(state);
        std::fs::remove_dir_all(workspace).ok();
        std::fs::remove_dir_all(state_root).ok();
    }

    #[tokio::test]
    async fn refuses_to_remove_a_running_task() {
        let (state, store, root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = root.to_string_lossy().into_owned();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.clone(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace, &task.id, 2).unwrap();

        let error = remove_task_data(&state, &workspace, &task.id, false)
            .await
            .unwrap_err();
        assert!(error.contains("Stop the task"), "{error}");
        assert!(store.task(&workspace, &task.id).unwrap().is_some());

        drop(store);
        drop(state);
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn continuing_cannot_claim_a_task_while_its_worktree_is_being_removed() {
        let (state, store, state_root) = crate::chat::test_support::state(AppConfig::default());
        let root = temp_root("task-remove-vs-continue");
        initialized_repository(&root);
        let workspace = root.to_str().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.into(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: two_card_plan(),
                created_at: 1,
            })
            .unwrap();
        store.claim_task(workspace, &task.id, 2).unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();
        let (entry, _) = ensure_task_worktree(&state, workspace, &claimed)
            .await
            .unwrap();
        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 3)
            .unwrap();

        let (_, execution) = claim_task_for_execution(&state, workspace, &task.id)
            .await
            .unwrap();
        let mut removal = std::pin::pin!(remove_task_data(&state, workspace, &task.id, false));
        assert!(futures_util::poll!(&mut removal).is_pending());
        drop(execution);
        assert!(removal.await.unwrap_err().contains("Stop the task"));
        assert!(Path::new(&entry.path).exists());
        assert!(branch_present(&root, entry.branch.as_deref().unwrap()));
        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 4)
            .unwrap();

        let mut removal = std::pin::pin!(remove_task_data(&state, workspace, &task.id, false));
        // Suspend Remove after it has checked the task, before its Git subprocess returns.
        assert!(futures_util::poll!(&mut removal).is_pending());
        let (removed, continued) = tokio::join!(removal, async {
            claim_task_for_execution(&state, workspace, &task.id)
                .await
                .map(|(previous, _)| previous)
        });
        let task_exists = store.task(workspace, &task.id).unwrap().is_some();
        let worktree_exists = Path::new(&entry.path).exists();
        let branch_exists = branch_present(&root, entry.branch.as_deref().unwrap());

        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(state_root).ok();
        assert!(
            continued.is_err()
                && removed.is_ok()
                && !task_exists
                && !worktree_exists
                && !branch_exists,
            "Continue: {continued:?}, Remove: {removed:?}, task: {task_exists}, worktree: {worktree_exists}, branch: {branch_exists}"
        );
    }
}
