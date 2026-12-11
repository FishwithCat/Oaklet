//! Push a finished chat into the queue and let a model decompose it.
//!
//! The queue command deliberately does not write a chat turn or start a run:
//! it snapshots the conversation, asks a planning model for an ordered plan,
//! and stores a `ready` task.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, State, WebviewWindow};

use crate::app::config::AppConfig;
use crate::app::windows::workspace_for_window;
use crate::store::{
    NewTask, NewUserTurn, PlanDetails, PlanRecord, PlanStep, TaskPriority, TaskStatus,
    TaskStepStatus, TaskView,
};
use crate::tools::{Cancel, Workspace, cap};
use crate::workspace::worktrees::{self, WorktreeRequest};
use crate::{AppState, SharedState};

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
你是 Oaklet 的任务规划器。用户刚结束一段讨论，并把它推送到任务队列。
把讨论变成 coding agent 可以逐步执行的任务。只返回一个 JSON 对象，不要 Markdown 代码块，不要解释。

字段：
objective（字符串）, changes（字符串）,
steps（数组）[{title（字符串）, outcome（字符串）, files（字符串数组）, components（字符串数组）, dependsOn（数字数组）, verification（字符串）}],
risks（字符串数组）, questions（字符串数组）

规则：
- 1–20 步，按执行顺序排列。
- 每一步必须可独立验证，粒度适合一次聚焦修改。
- dependsOn 使用从 0 开始的步骤编号（第一个步骤是 0），只能引用更早的步骤；没有依赖时用 []。
- files 使用 workspace 相对路径。
- 只包含讨论已经要求的工作；不要添加重构、优化或推测性功能。
- 如果讨论中已有计划，保持其顺序和范围。
- 尚未决定的事项放进 questions，不要替用户猜。
- objective、changes、每一步的 title / outcome / verification 不能为空。
- steps、files、components、dependsOn、risks、questions 必须是数组；即使只有一项也用数组。
- objective、changes、title、outcome、verification 都是单个字符串；有多条内容时用换行合并。";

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
        prompt.push_str("# 推送备注\n");
        prompt.push_str(&input.note);
        prompt.push_str("\n\n");
    }
    if let Some(plan) = &input.plan {
        let planned = render_plan(plan);
        if !planned.trim().is_empty() {
            prompt.push_str("# 最近计划\n");
            prompt.push_str(&planned);
            prompt.push('\n');
        }
    }
    if !input.documents.is_empty() {
        prompt.push_str("# 计划文档\n");
        for (path, text) in &input.documents {
            prompt.push_str("## ");
            prompt.push_str(path);
            prompt.push('\n');
            prompt.push_str(text.trim());
            prompt.push_str("\n\n");
        }
    }
    prompt.push_str("# 会话\n");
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
        priority: TaskPriority::Normal,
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

/// Reorder the queue without changing the plan or its step order.
#[tauri::command]
pub fn task_set_priority(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
    priority: TaskPriority,
) -> Result<TaskView, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let task = state.chat.store().set_task_priority(
        &workspace.to_string_lossy(),
        &task_id,
        priority,
        crate::store::now_ms(),
    )?;
    emit_changed(&app, window.label(), &task.id);
    Ok(task)
}

/// Remove a queue entry that has not started; paused and done work is kept.
#[tauri::command]
pub fn task_remove(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    task_id: String,
) -> Result<(), String> {
    let workspace = workspace_for_window(&state, window.label())?;
    state
        .chat
        .store()
        .remove_task(&workspace.to_string_lossy(), &task_id)?;
    emit_changed(&app, window.label(), &task_id);
    Ok(())
}

/// Result of starting a queued task: the refreshed task and its chat.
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
    let store = state.chat.store();
    let task = store
        .task(workspace, task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    if !matches!(task.status, TaskStatus::Ready | TaskStatus::Paused) {
        return Err("Only ready or paused tasks can be executed.".into());
    }
    let previous = task.status;
    let claimed = store.claim_task(workspace, task_id, crate::store::now_ms())?;
    match prepare_execution(app, state, window, workspace, &claimed, previous).await {
        Ok(execution) => {
            emit_changed(app, window, task_id);
            Ok(execution)
        }
        Err(error) => {
            // A claimed task must never stay running when nothing started.
            let attached = store
                .task_by_id(task_id)?
                .is_some_and(|task| task.session_id.is_some());
            let status = if attached {
                TaskStatus::Paused
            } else {
                previous
            };
            let now = crate::store::now_ms();
            if let Err(restore) = store.restore_task(task_id, status, Some(&error), now) {
                crate::shared::log::key(format_args!(
                    "[oaklet] could not release task {task_id}: {restore}"
                ));
            }
            emit_changed(app, window, task_id);
            Err(error)
        }
    }
}

async fn prepare_execution(
    app: &AppHandle,
    state: &SharedState,
    window: &str,
    workspace: &str,
    claimed: &TaskView,
    previous: TaskStatus,
) -> Result<TaskExecution, String> {
    let store = state.chat.store();
    let (session_id, directory, resume) =
        execution_target(state, workspace, claimed, previous).await?;

    let task = store
        .task_by_id(&claimed.id)?
        .ok_or_else(|| "This task no longer exists.".to_string())?;
    let mut config = state
        .config
        .lock()
        .map_err(|_| "Agent state is unavailable.".to_string())?
        .clone();
    config.workspace = directory;
    let turn = NewUserTurn {
        message: json!({ "role": "user", "content": execution_prompt(&task, resume) }),
        display: Some(json!({ "text": format!("Execute queued task: {}", task.title) })),
        title: (!resume).then(|| task.title.clone()),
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
        None,
        cancel,
        cancel_handle,
    )?;
    // `task` was read after the session/worktree was attached and before the
    // run started; starting a run does not change the task row. Avoid a second
    // read that could fail after the run is already active and make the caller
    // pause a task that is actually running.
    Ok(TaskExecution { task, session_id })
}

/// Choose the execution chat and worktree for a claimed task.
///
/// A paused task continues in the chat and worktree it already owns. A ready
/// task, or a paused one with no recorded checkout, gets a fresh isolated
/// worktree before its run starts.
async fn execution_target(
    state: &SharedState,
    workspace: &str,
    claimed: &TaskView,
    previous: TaskStatus,
) -> Result<(String, String, bool), String> {
    let store = state.chat.store();
    match (
        previous,
        claimed.session_id.as_deref(),
        claimed.worktree_path.as_deref(),
    ) {
        (TaskStatus::Paused, Some(session_id), Some(path)) => {
            let checkout = store.worktree(session_id)?;
            if checkout.archived {
                return Err(
                    "This task's execution chat is archived. Unarchive it before continuing."
                        .into(),
                );
            }
            if checkout.restoring {
                return Err("This task's worktree has an incomplete restoration.".into());
            }
            let entry = checkout
                .active
                .last()
                .filter(|entry| entry.path == path)
                .ok_or_else(|| {
                    "The task worktree is no longer attached to its chat. Recover it from the execution chat before continuing."
                        .to_string()
                })?;
            worktrees::validate(entry)
                .await
                .map_err(|error| format!("The task worktree is unavailable: {error}"))?;
            if store.plan_state(session_id)?.pending {
                return Err(
                    "This task is waiting for plan confirmation. Confirm the plan in its chat before continuing."
                        .into(),
                );
            }
            Ok((session_id.to_string(), path.to_string(), true))
        }
        _ => {
            let session_id = state.next_id();
            let generated = crate::chat::worktree::generated_name(state, &session_id);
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
            let now = crate::store::now_ms();
            store.create_session(&session_id, workspace, now)?;
            let mut checkout = store.worktree(&session_id)?;
            crate::chat::worktree::save_entry(
                store,
                &session_id,
                &mut checkout,
                entry.clone(),
                true,
            )?;
            store.attach_task_session(
                &claimed.id,
                &session_id,
                &entry.path,
                entry.branch.as_deref(),
                now,
            )?;
            Ok((session_id, entry.path, false))
        }
    }
}

/// Stop the run that is advancing a task; the run settles the task as paused.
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
    let store = state.chat.store();
    let task = store
        .task(&workspace, &task_id)?
        .ok_or_else(|| "Task not found in this workspace.".to_string())?;
    if task.status != TaskStatus::Running {
        return Err("Only running tasks can be stopped.".into());
    }
    let session_id = task
        .session_id
        .clone()
        .ok_or_else(|| "This task has no execution chat yet.".to_string())?;
    if !crate::chat::stop_session_now(state.inner(), window.label(), &session_id)
        && let Err(error) = store.settle_task(
            &task.id,
            TaskStatus::Paused,
            Some("Stopped."),
            crate::store::now_ms(),
        )
    {
        crate::shared::log::key(format_args!(
            "[oaklet] could not settle stopped task {}: {error}",
            task.id
        ));
    }
    emit_changed(&app, window.label(), &task_id);
    store
        .task_by_id(&task_id)?
        .ok_or_else(|| "This task no longer exists.".to_string())
}

fn first_unfinished(task: &TaskView) -> Option<u64> {
    task.steps
        .iter()
        .find(|step| step.status != TaskStepStatus::Done)
        .map(|step| step.number)
}

fn execution_prompt(task: &TaskView, resume: bool) -> String {
    let mut prompt = String::from(
        "用户把下面这个任务从已结束的讨论中推送到队列，并点击了执行。\n\
         请在当前 worktree 中按给定顺序实施。\n\n\
         对每一步：\n\
         1. 开始前调用 task_step，status = \"started\"。\n\
         2. 完成修改并运行该步骤的验证。\n\
         3. 验证通过后调用 task_step，status = \"done\"；如果被阻塞，调用 task_step，status = \"failed\" 并写 note，然后停下来说明。\n\n\
         task_step 的 done 会在任务 worktree 中自动 git add/commit 当前改动；\n\
         不要自行执行 git commit，也不要把多个步骤的改动攒到最后一起提交。\n\
         不要创建或切换到其他 worktree；所有改动都在当前任务 worktree 中完成。\n\
         如果自动 commit 失败（例如 Git user.name/user.email 未配置），停下来说明原因，不要擅自修改 Git 身份。\n\n\
         严格按 01、02、03… 的编号顺序执行，不要开始依赖尚未完成的步骤，不要跳过验证。\n\
         如果计划本身有问题，或实施需要架构变更，停下来说明并等待用户；不要自行扩大范围。\n\n",
    );
    prompt.push_str(&format!(
        "任务：{}\n目标：{}\n改动：{}\n",
        task.title, task.objective, task.changes
    ));
    if resume {
        let completed = task
            .steps
            .iter()
            .filter(|step| step.status == TaskStepStatus::Done)
            .map(|step| format!("{:02} {}", step.number, step.title))
            .collect::<Vec<_>>();
        if !completed.is_empty() {
            prompt.push_str(&format!("已完成：{}\n", completed.join("；")));
        }
        match first_unfinished(task) {
            Some(next) => prompt.push_str(&format!(
                "从第 {next} 步继续。不要重做已完成步骤。只执行以下未完成步骤：\n"
            )),
            // A crash can land after the last step committed but before the
            // run settled. Continue into a short verification turn instead of
            // telling the model to resume from step 1.
            None => prompt.push_str(
                "所有步骤都已完成。请检查 worktree 的最终状态和未提交改动，\
                 确认没有遗留工作后结束本轮。\n",
            ),
        }
    } else {
        prompt.push_str("步骤：\n");
    }
    for step in task
        .steps
        .iter()
        .filter(|step| !resume || step.status != TaskStepStatus::Done)
    {
        prompt.push_str(&format!(
            "{:02}. {}\n    Outcome: {}\n",
            step.number, step.title, step.outcome
        ));
        if !step.files.is_empty() {
            prompt.push_str(&format!("    Files: {}\n", step.files.join(", ")));
        }
        if !step.depends_on.is_empty() {
            let dependencies = step
                .depends_on
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            prompt.push_str(&format!("    Depends on: {dependencies}\n"));
        }
        if let Some(note) = step.note.as_deref().filter(|note| !note.is_empty()) {
            prompt.push_str(&format!("    Previous note: {note}\n"));
        }
        prompt.push_str(&format!("    Verification: {}\n", step.verification));
    }
    if !task.risks.is_empty() {
        prompt.push_str("\n风险：\n");
        for risk in &task.risks {
            prompt.push_str(&format!("- {risk}\n"));
        }
    }
    if !task.questions.is_empty() {
        prompt.push_str("\n待确认问题：\n");
        for question in &task.questions {
            prompt.push_str(&format!("- {question}\n"));
        }
    }
    prompt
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
        let note = prompt.find("# 推送备注").unwrap();
        let plan = prompt.find("# 最近计划").unwrap();
        let documents = prompt.find("# 计划文档").unwrap();
        let chat = prompt.find("# 会话").unwrap();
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
        let response = planner_response(&plan_body());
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
        assert_eq!(task.steps.len(), 2);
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
                .contains("# 会话")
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
        assert!(prompt.contains("# 最近计划"), "{prompt}");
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

    #[test]
    fn execution_prompt_lists_steps_and_resumes_only_unfinished_ones() {
        let store = crate::store::Store::in_memory().unwrap();
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: "/tmp/queue".into(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: PlanDetails {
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
                            files: Vec::new(),
                            components: Vec::new(),
                            depends_on: vec![1],
                            verification: "pnpm test".into(),
                        },
                    ],
                    risks: vec!["Keep it small".into()],
                    questions: vec!["Read-only?".into()],
                },
                priority: TaskPriority::Normal,
                created_at: 1,
            })
            .unwrap();

        let prompt = execution_prompt(&task, false);
        assert!(prompt.contains("01. First"));
        assert!(prompt.contains("Verification: cargo test"));
        assert!(prompt.contains("Depends on: 1"));
        assert!(prompt.contains("风险：\n- Keep it small"));
        assert!(prompt.contains("待确认问题：\n- Read-only?"));
        assert!(!prompt.contains("已完成"));

        store.claim_task("/tmp/queue", &task.id, 2).unwrap();
        store
            .finish_task_step(&task.id, 1, None, None, "", 3)
            .unwrap();
        let resumed = store.task_by_id(&task.id).unwrap().unwrap();
        let prompt = execution_prompt(&resumed, true);
        assert!(prompt.contains("已完成：01 First"));
        assert!(prompt.contains("从第 2 步继续"));
        assert!(!prompt.contains("01. First\n"));
        assert!(prompt.contains("02. Second"));

        store
            .finish_task_step(&task.id, 2, None, None, "", 4)
            .unwrap();
        let completed = store.task_by_id(&task.id).unwrap().unwrap();
        let prompt = execution_prompt(&completed, true);
        assert!(prompt.contains("所有步骤都已完成"), "{prompt}");
        assert!(!prompt.contains("从第"), "{prompt}");
        assert!(!prompt.contains("02. Second"), "{prompt}");
    }

    #[tokio::test]
    async fn execution_reuses_the_worktree_and_chat_after_a_pause() {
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
                plan: PlanDetails {
                    objective: "Ship it".into(),
                    changes: "Add the queue".into(),
                    steps: vec![PlanStep {
                        title: "First".into(),
                        outcome: "First works".into(),
                        files: Vec::new(),
                        components: Vec::new(),
                        depends_on: Vec::new(),
                        verification: "cargo test".into(),
                    }],
                    risks: Vec::new(),
                    questions: Vec::new(),
                },
                priority: TaskPriority::Normal,
                created_at: 1,
            })
            .unwrap();
        store.claim_task(&workspace_string, &task.id, 10).unwrap();
        let claimed = store.task_by_id(&task.id).unwrap().unwrap();

        let (session_id, path, resume) =
            execution_target(&state, &workspace_string, &claimed, TaskStatus::Ready)
                .await
                .unwrap();
        assert!(!resume);
        assert!(Path::new(&path).is_dir(), "the task worktree was created");
        let attached = store.task_by_id(&task.id).unwrap().unwrap();
        assert_eq!(attached.session_id.as_deref(), Some(session_id.as_str()));
        assert_eq!(attached.worktree_path.as_deref(), Some(path.as_str()));
        assert!(attached.branch.is_some());
        let checkout = store.worktree(&session_id).unwrap();
        assert_eq!(
            checkout.active.last().map(|entry| entry.path.as_str()),
            Some(path.as_str())
        );
        assert_eq!(checkout.created.len(), 1);

        store
            .settle_task(&task.id, TaskStatus::Paused, Some("Stopped."), 20)
            .unwrap();
        let claimed = store.claim_task(&workspace_string, &task.id, 30).unwrap();
        let (resumed_session, resumed_path, resume) =
            execution_target(&state, &workspace_string, &claimed, TaskStatus::Paused)
                .await
                .unwrap();
        assert!(resume);
        assert_eq!(resumed_session, session_id);
        assert_eq!(resumed_path, path);
        let checkout = store.worktree(&session_id).unwrap();
        assert_eq!(checkout.created.len(), 1, "no second worktree was created");
        assert_eq!(checkout.active.len(), 1);

        drop(store);
        drop(state);
        std::fs::remove_dir_all(workspace).ok();
        std::fs::remove_dir_all(state_root).ok();
    }
}
