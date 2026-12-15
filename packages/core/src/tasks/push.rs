//! Turn a finished chat into a queued task.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, State, WebviewWindow};

mod planner;

use super::{emit_changed, truncate_chars};
use crate::app::config::AppConfig;
use crate::app::windows::workspace_for_window;
use crate::store::{NewTask, PlanDetails, TaskView};
use crate::tools::{Cancel, Workspace};
use crate::{AppState, SharedState};
use planner::{DecomposeInput, decompose};

const MAX_MESSAGE_CHARS: usize = 4_000;
const MAX_ASSISTANT_SCAN_CHARS: usize = 20_000;
const MAX_DOCUMENTS: usize = 3;
const MAX_DOCUMENT_BYTES: usize = 32 * 1024;
const MIN_TRANSCRIPT_CHARS: usize = 8_000;
const MAX_TRANSCRIPT_CHARS: usize = 48_000;
const TRUNCATED_HEADER: &str = "[Earlier conversation truncated]\n\n";

struct Snapshot {
    transcript: String,
    last_assistant: String,
    assistant_messages: usize,
}

/// Extract the optional note after a leading `/task`.
///
/// Only a command token at the start of the message counts. `/tasking`,
/// `please /task`, and `/task,` are ordinary text.
pub(crate) fn task_command_note(text: &str) -> Option<&str> {
    const COMMAND: &str = "/task";
    let text = text.trim_start();
    let command = text.get(..COMMAND.len())?;
    if !command.eq_ignore_ascii_case(COMMAND) {
        return None;
    }
    let rest = &text[COMMAND.len()..];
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
        let Some(text) = content_text(&message["content"]) else {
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

fn content_text(content: &Value) -> Option<String> {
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

/// Everything the planner needs, captured before a background push starts.
///
/// Snapshotting up front means messages typed while the planner runs cannot
/// change the chat that is being pushed.
struct PreparedPush {
    workspace: String,
    source_session_id: String,
    source_title: String,
    plan_is_current: bool,
    input: DecomposeInput,
    config: AppConfig,
}

fn prepare_push(
    state: &AppState,
    workspace: &Path,
    session_id: &str,
    text: &str,
) -> Result<PreparedPush, String> {
    let note = task_command_note(text)
        .ok_or_else(|| "Start the message with /task to create a task.".to_string())?;
    let store = state.chat.store();
    let meta = store
        .session_meta(session_id)?
        .ok_or_else(|| "This chat no longer exists.".to_string())?;
    if Path::new(&meta.workspace) != workspace {
        return Err("This chat belongs to another workspace.".into());
    }
    if meta.turns == 0 {
        return Err("Send a message before adding this chat to the task queue.".into());
    }
    if store.worktree(session_id)?.active.last().is_some() {
        return Err("Use /task from the project checkout.".into());
    }

    let config = state
        .config
        .lock()
        .map_err(|_| "Agent state is unavailable.".to_string())?
        .clone();
    let chat = store.task_snapshot(session_id)?;
    let snapshot = snapshot(&chat.messages, transcript_budget(&config));
    let plan = chat.plan;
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
        plan_is_current: chat.plan_is_current,
        input,
        config,
    })
}

async fn reusable_plan(prepared: &PreparedPush) -> Option<PlanDetails> {
    if !prepared.plan_is_current || !prepared.input.note.is_empty() {
        return None;
    }
    let plan = prepared.input.plan.as_ref()?;
    let details = crate::tools::validated_plan(plan.details.as_ref()?)?;
    if let Some(validation) = &plan.validation
        && (validation.status != crate::store::PlanValidationStatus::Verified
            || !validation.valid
            || crate::chat::commands::baseline_changed(&prepared.workspace, validation)
                .await
                .ok()?)
    {
        return None;
    }
    Some(details)
}

async fn finish_push(state: &AppState, prepared: PreparedPush) -> Result<TaskView, String> {
    let store = state.chat.store();
    let details = match reusable_plan(&prepared).await {
        Some(details) => details,
        None => decompose(&prepared.config, &prepared.input).await?,
    };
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::store::{EventPayload, NewUserTurn, PlanStatus, RunEnd, RunUsage};
    use crate::tasks::test_support::{
        config, plan_body, planner_response, seed_chat, server, two_card_plan,
    };
    use crate::tools::test_support::temp_root;
    use crate::workspace::worktrees::{Checkout, SessionWorktree};

    #[test]
    fn only_a_leading_task_command_supplies_a_note() {
        assert_eq!(task_command_note("/task"), Some(""));
        assert_eq!(task_command_note("/TASK note"), Some("note"));
        assert_eq!(task_command_note("/task\nnote"), Some("note"));
        assert_eq!(
            task_command_note("  /task focus on the board"),
            Some("focus on the board")
        );
        assert_eq!(task_command_note("/tasking"), None);
        assert_eq!(task_command_note("/task,"), None);
        assert_eq!(task_command_note("please /task this"), None);
        assert_eq!(task_command_note("explain /task"), None);
        assert_eq!(task_command_note("/push"), None);
        assert_eq!(task_command_note("/queue"), None);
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
            "/task focus on the board",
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

    fn seed_plan(store: &crate::store::Store, workspace: &str, status: PlanStatus) {
        store.create_session("s", workspace, 1).unwrap();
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
                    status,
                    steps: "1. Preserve the plan order".into(),
                    details: Some(Box::new(two_card_plan())),
                    validation: None,
                }],
                compaction: None,
                context: None,
                usage: RunUsage::default(),
                error: None,
            })
            .unwrap();
    }

    #[tokio::test]
    async fn current_plan_queues_offline_with_original_dependencies_and_stays_pending() {
        let (state, store, root) = crate::chat::test_support::state(config(String::new()));
        seed_plan(&store, &root.to_string_lossy(), PlanStatus::Pending);
        let original = store.latest_plan("s").unwrap();
        let task = push_task(&state, &root, "s", "/task").await.unwrap();
        assert_eq!(task.status, crate::store::TaskStatus::Ready);
        assert_eq!(task.objective, "Ship it");
        assert_eq!(task.steps[1].depends_on, vec![1]);
        assert_eq!(store.latest_plan("s").unwrap(), original);
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn a_note_or_later_user_message_requires_replanning() {
        for command in ["/task focus on the board", "/task"] {
            let (base_url, seen, handle) = server(&planner_response(&plan_body()));
            let (state, store, root) = crate::chat::test_support::state(config(base_url));
            seed_plan(&store, &root.to_string_lossy(), PlanStatus::Pending);
            if command == "/task" {
                let turn = NewUserTurn {
                    message: json!({"role":"user","content":"focus on the board"}),
                    display: None,
                    title: None,
                };
                let start = store.begin_run("s", "later", &turn, 4).unwrap();
                store
                    .finish_run(&RunEnd {
                        session_id: "s".into(),
                        run_id: "later".into(),
                        start_seq: start.start_seq,
                        status: "done",
                        finished_at: 5,
                        appended: Vec::new(),
                        compaction: None,
                        context: None,
                        usage: RunUsage::default(),
                        error: None,
                    })
                    .unwrap();
            }
            let task = push_task(&state, &root, "s", command).await.unwrap();
            assert_eq!(task.objective, "Implement the Queue view");
            let request = seen.lock().unwrap().clone();
            assert!(request.contains("# Latest plan"));
            assert!(request.contains("1. Preserve the plan order"));
            assert!(request.contains("focus on the board"));
            handle.join().unwrap();
            std::fs::remove_dir_all(root).ok();
        }
    }

    #[tokio::test]
    async fn consumed_unverified_and_invalid_plans_are_not_reused() {
        let (state, store, root) = crate::chat::test_support::state(config(String::new()));
        seed_plan(&store, &root.to_string_lossy(), PlanStatus::Accepted);
        let mut prepared = prepare_push(&state, &root, "s", "/task").unwrap();
        assert!(reusable_plan(&prepared).await.is_none());
        prepared.plan_is_current = true;
        let plan = prepared.input.plan.as_mut().unwrap();
        plan.status = PlanStatus::Pending;
        plan.validation = Some(crate::store::PlanValidation::default());
        assert!(reusable_plan(&prepared).await.is_none());
        let plan = prepared.input.plan.as_mut().unwrap();
        plan.validation = None;
        plan.details.as_mut().unwrap().steps[1].depends_on = vec![2];
        assert!(reusable_plan(&prepared).await.is_none());
        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn retries_only_insert_a_task_on_success() {
        use crate::compaction::test_support::summary_server_with;
        for success in [false, true] {
            let empty = planner_response(" ");
            let last = if success {
                planner_response(&plan_body())
            } else {
                empty.clone()
            };
            let (url, seen, handle) =
                summary_server_with(vec![(200, &empty), (200, &empty), (200, &last)]);
            let (state, store, root) = crate::chat::test_support::state(config(url));
            let workspace = root.to_string_lossy();
            seed_chat(&store, &workspace);
            let result = push_task(&state, &root, "s", "/task").await;
            assert_eq!(result.is_ok(), success, "{result:?}");
            if let Err(error) = result {
                assert!(error.contains("3 attempts"), "{error}");
            }
            assert_eq!(
                store.list_tasks(&workspace).unwrap().len(),
                usize::from(success)
            );
            assert_eq!(seen.lock().unwrap().len(), 3);
            handle.join().unwrap();
            std::fs::remove_dir_all(&root).ok();
        }
    }

    #[tokio::test]
    async fn push_rejects_empty_chats_and_active_worktrees() {
        let (state, store, root) = crate::chat::test_support::state(AppConfig::default());
        let workspace = root.to_string_lossy().into_owned();
        store.create_session("empty", &workspace, 1).unwrap();
        let error = push_task(state.as_ref(), Path::new(&workspace), "empty", "/task")
            .await
            .unwrap_err();
        assert!(error.contains("Send a message"), "{error}");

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
        let error = push_task(state.as_ref(), Path::new(&workspace), "user-only", "/task")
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
        let error = push_task(state.as_ref(), Path::new(&workspace), "s", "/task")
            .await
            .unwrap_err();
        assert!(error.contains("project checkout"), "{error}");

        drop(store);
        drop(state);
        std::fs::remove_dir_all(&root).ok();
    }
}
