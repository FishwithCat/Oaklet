//! Queue task progress registration.
//!
//! Only execution runs register this tool, so ordinary chats cannot move task
//! cards. Completing a step commits the task worktree before the card moves.

use std::{collections::HashSet, path::Path};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::AppHandle;

use super::{Tool, ToolContext, ToolError, ToolOutput, parse_args};
use crate::store::{Store, TaskStatus, TaskStepStatus, TaskView};
use crate::workspace::git;

pub(crate) struct TaskStepTool {
    pub store: Store,
    pub run: Option<crate::chat::RunContext>,
    pub task_id: String,
    pub step: u64,
    pub app: Option<AppHandle>,
    pub window: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StepStatus {
    Started,
    Done,
    Failed,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// One-based step number from the task plan.
    step: u64,
    status: StepStatus,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    commit_subject: Option<String>,
    #[serde(default)]
    steer_results: Vec<SteerResult>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SteerResult {
    id: i64,
    result: String,
}

const MAX_HANDOFF_CHARS: usize = 800;
const MAX_COMMIT_SUBJECT_CHARS: usize = 100;

fn required_handoff(value: Option<&str>, field: &str, status: &str) -> Result<String, ToolError> {
    let text = value.unwrap_or("").trim();
    if text.is_empty() {
        return Err(ToolError::Failed(format!(
            "task_step({status}) requires a non-empty {field}."
        )));
    }
    let length = text.chars().count();
    if length > MAX_HANDOFF_CHARS {
        return Err(ToolError::Failed(format!(
            "The {field} is {length} characters; keep it to {MAX_HANDOFF_CHARS} or fewer."
        )));
    }
    Ok(text.to_string())
}

impl Tool for TaskStepTool {
    fn name(&self) -> &str {
        "task_step"
    }

    fn description(&self) -> &str {
        "Record queue-task step progress. Call with started before working on a step. Call with done after its verification passes, with a summary and commit_subject; done stages and commits the task worktree. Call with failed when blocked, with a note."
    }

    fn guidance(&self) -> &str {
        "For a queued task, report every step through task_step in numeric order. Before done, handle and verify every numbered Card steer. Report each outcome and its verification in steer_results. If any request cannot be completed, call failed with a note and stop. done requires a summary of what changed, how it was verified, and what the next card must know. Review the final changes and write a commit_subject that names the specific feature, fix, or other change delivered by this card. Follow the repository's commit conventions and validate the message with its configured checks when available. Use Conventional Commits if no repository convention exists. Leave task names, step numbers, and verification details out of the subject. Do not create or confirm plans inside a card; if the plan needs an architecture change, call failed with a note and stop. Never run git commit yourself; done commits the task worktree."
    }

    fn access(&self) -> super::ToolAccess {
        // Progress reporting must stay callable if the run narrows to
        // read-only after an architecture assessment; the task checks below
        // decide whether a transition is still legal.
        super::ToolAccess::ReadOnly
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "step": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "One-based step number from the task plan."
                },
                "status": {
                    "type": "string",
                    "enum": ["started", "done", "failed"],
                    "description": "started: beginning the step. done: verification passed. failed: blocked."
                },
                "note": {
                    "type": "string",
                    "description": "Why the step is blocked; required when status is failed, at most 800 characters."
                },
                "summary": {
                    "type": "string",
                    "description": "Required when status is done: 1-5 sentences on what changed, how it was verified, and what the next card must know. At most 800 characters."
                },
                "commit_subject": {
                    "type": "string",
                    "maxLength": MAX_COMMIT_SUBJECT_CHARS,
                    "description": "Required when status is done. One line describing the change actually delivered by this card, following the repository's commit conventions, e.g. 'fix(capture): clear the selection when leaving the drawing tool'."
                },
                "steer_results": {
                    "type": "array",
                    "description": "For done, report every accepted Card steer by its number. Include how each request was handled and verified.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "integer", "minimum": 1 },
                            "result": { "type": "string", "maxLength": 800 }
                        },
                        "required": ["id", "result"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["step", "status"],
            "additionalProperties": false
        })
    }

    fn summary(&self, args: &Value) -> String {
        match (
            args.get("step").and_then(Value::as_u64),
            args.get("status").and_then(Value::as_str),
        ) {
            (Some(step), Some(status)) => format!("step {step} {status}"),
            _ => String::new(),
        }
    }

    fn execute<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Arguments = parse_args(args)?;
            if args.step != self.step {
                return Err(ToolError::Failed(format!(
                    "This run advances step {}; step {} belongs to another card.",
                    self.step, args.step
                )));
            }
            let task = self
                .store
                .task_by_id(&self.task_id)
                .map_err(ToolError::Failed)?
                .ok_or_else(|| ToolError::Failed("This task no longer exists.".into()))?;
            if task.status != TaskStatus::Running {
                return Err(ToolError::Failed(
                    "This task is not running. Continue it from the Queue before reporting progress."
                        .into(),
                ));
            }
            let step = task
                .steps
                .iter()
                .find(|step| step.number == args.step)
                .ok_or_else(|| {
                    ToolError::Failed(format!(
                        "Step {} does not exist; the task has {} steps.",
                        args.step,
                        task.steps.len()
                    ))
                })?;

            if step.status == TaskStepStatus::Done {
                return match args.status {
                    StepStatus::Done | StepStatus::Started => Ok(ToolOutput::text(next_hint(
                        &task,
                        args.step,
                        step.commit_sha.as_deref(),
                    ))),
                    StepStatus::Failed => Err(ToolError::Failed(format!(
                        "Step {} is already done and cannot be marked failed.",
                        args.step
                    ))),
                };
            }
            if self.run.is_some() && step.status == TaskStepStatus::Failed {
                return Err(ToolError::Failed(
                    "This card failed. Use Continue in Queue to retry it.".into(),
                ));
            }

            match args.status {
                StepStatus::Started => {
                    check_order(&task, args.step)?;
                    self.store
                        .start_task_step(
                            &task.id,
                            args.step,
                            args.note.as_deref(),
                            crate::store::now_ms(),
                        )
                        .map_err(ToolError::Failed)?;
                }
                StepStatus::Done => {
                    check_order(&task, args.step)?;
                    let summary = required_handoff(args.summary.as_deref(), "summary", "done")?;
                    let subject = args.commit_subject.as_deref().unwrap_or_default().trim();
                    if subject.is_empty()
                        || subject.chars().count() > MAX_COMMIT_SUBJECT_CHARS
                        || subject.chars().any(char::is_control)
                    {
                        return Err(ToolError::Failed(format!(
                            "task_step(done) requires a non-empty, single-line commit_subject of at most {MAX_COMMIT_SUBJECT_CHARS} characters."
                        )));
                    }
                    if let Some(run) = &self.run {
                        let mut reported = HashSet::new();
                        for result in &args.steer_results {
                            required_handoff(Some(&result.result), "steer result", "done")?;
                            if !reported.insert(result.id) {
                                return Err(ToolError::Failed("Report each steer once.".into()));
                            }
                        }
                        if ctx.cancel.is_cancelled() {
                            return Err(ToolError::Cancelled);
                        }
                        run.begin_card_commit(&reported, &ctx.cancel)
                            .map_err(ToolError::Failed)?;
                    }
                    // Record the step as running first so a commit failure
                    // leaves a visible in-progress card instead of a pending
                    // one, even when the model skipped `started`.
                    self.store
                        .start_task_step(&task.id, args.step, None, crate::store::now_ms())
                        .map_err(ToolError::Failed)?;
                    let path = task.worktree_path.clone().ok_or_else(|| {
                        ToolError::Failed("This task has no worktree to commit.".into())
                    })?;
                    let message = format!(
                        "{subject}\n\nTask: {}\nStep: {}/{}",
                        task.id,
                        args.step,
                        task.steps.len()
                    );
                    let project = self
                        .store
                        .task_workspace(&task.id)
                        .map_err(ToolError::Failed)?
                        .ok_or_else(|| ToolError::Failed("Task not found.".into()))?;
                    let _mutation = crate::workspace::worktrees::MUTATION.lock().await;
                    crate::workspace::worktrees::validate_task_checkout(
                        Path::new(&project),
                        Path::new(&path),
                        task.branch.as_deref(),
                    )
                    .await
                    .map_err(ToolError::Failed)?;
                    let sha = tauri::async_runtime::spawn_blocking(move || {
                        git::commit_all(Path::new(&path), &message)
                    })
                    .await
                    .map_err(|error| {
                        ToolError::Failed(format!("Could not run the task commit: {error}"))
                    })?
                    .map_err(ToolError::Failed)?;
                    self.store
                        .finish_task_step(
                            &task.id,
                            args.step,
                            sha.as_deref(),
                            args.note.as_deref(),
                            &summary,
                            crate::store::now_ms(),
                        )
                        .map_err(ToolError::Failed)?;
                    if let Some(app) = &self.app {
                        crate::tasks::emit_changed(app, &self.window, &task.id);
                    }
                    let updated = self
                        .store
                        .task_by_id(&task.id)
                        .map_err(ToolError::Failed)?
                        .ok_or_else(|| ToolError::Failed("This task no longer exists.".into()))?;
                    return Ok(ToolOutput::text(next_hint(
                        &updated,
                        args.step,
                        sha.as_deref(),
                    )));
                }
                StepStatus::Failed => {
                    let note = required_handoff(args.note.as_deref(), "note", "failed")?;
                    self.store
                        .fail_task_step(&task.id, args.step, Some(&note), crate::store::now_ms())
                        .map_err(ToolError::Failed)?;
                    if let Some(app) = &self.app {
                        crate::tasks::emit_changed(app, &self.window, &task.id);
                    }
                    return Ok(ToolOutput::text(format!(
                        "Step {} marked failed. Stop here and explain what is blocking the task.",
                        args.step
                    )));
                }
            }

            if let Some(app) = &self.app {
                crate::tasks::emit_changed(app, &self.window, &task.id);
            }
            Ok(ToolOutput::text(format!(
                "Step {} started. Work on it, run its verification, then call task_step with status done.",
                args.step
            )))
        })
    }
}

/// Steps before `number` and explicit dependencies must all be done.
fn check_order(task: &TaskView, number: u64) -> Result<(), ToolError> {
    let unfinished: Vec<String> = task
        .steps
        .iter()
        .filter(|step| step.number < number && step.status != TaskStepStatus::Done)
        .map(|step| format!("{} — {}", step.number, step.title))
        .collect();
    if !unfinished.is_empty() {
        return Err(ToolError::Failed(format!(
            "Step {number} cannot start yet. Complete these steps first: {}.",
            unfinished.join("; ")
        )));
    }
    let current = task.steps.iter().find(|step| step.number == number);
    let blockers: Vec<String> = current
        .map(|step| step.depends_on.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|dependency| {
            task.steps
                .iter()
                .find(|step| step.number == *dependency)
                .filter(|step| step.status != TaskStepStatus::Done)
                .map(|step| format!("{} — {}", step.number, step.title))
        })
        .collect();
    if !blockers.is_empty() {
        return Err(ToolError::Failed(format!(
            "Step {number} is blocked by unfinished dependencies: {}.",
            blockers.join("; ")
        )));
    }
    Ok(())
}

fn next_hint(task: &TaskView, number: u64, commit: Option<&str>) -> String {
    if task
        .steps
        .iter()
        .find(|step| step.status != TaskStepStatus::Done)
        .is_none()
    {
        return "All steps are done. End this turn with a short summary.".into();
    }
    let done = match commit {
        Some(sha) => format!(
            "Step {number} committed as {}.",
            sha.chars().take(7).collect::<String>()
        ),
        None => format!("Step {number} completed with no changes to commit."),
    };
    format!("{done} This card is complete. End this turn; the next card starts automatically.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewTask, PlanDetails, PlanStep};
    use crate::tools::test_support::temp_root;
    use crate::tools::{Access, Workspace};

    fn task() -> TaskView {
        TaskView {
            id: "t1".into(),
            title: "Ship the queue".into(),
            status: TaskStatus::Running,
            objective: "Ship it".into(),
            changes: "Add cards".into(),
            steps: vec![
                crate::store::TaskStepView {
                    number: 1,
                    title: "Add the store".into(),
                    outcome: "Store works".into(),
                    files: Vec::new(),
                    components: Vec::new(),
                    depends_on: Vec::new(),
                    verification: "cargo test".into(),
                    status: TaskStepStatus::Done,
                    note: None,
                    commit_sha: Some("abcdef0123456789".into()),
                    session_id: None,
                    attempt: 0,
                    summary: None,
                },
                crate::store::TaskStepView {
                    number: 2,
                    title: "Add the board".into(),
                    outcome: "Board renders".into(),
                    files: Vec::new(),
                    components: Vec::new(),
                    depends_on: vec![1],
                    verification: "pnpm test".into(),
                    status: TaskStepStatus::Pending,
                    note: None,
                    commit_sha: None,
                    session_id: None,
                    attempt: 0,
                    summary: None,
                },
            ],
            risks: Vec::new(),
            questions: Vec::new(),
            source_session_id: None,
            source_session_title: String::new(),
            current_step: Some(2),
            branch: None,
            merged_into: Vec::new(),
            worktree_path: None,
            error: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn enforces_numeric_order_and_names_unfinished_steps() {
        let mut task = task();
        assert!(check_order(&task, 2).is_ok());
        task.steps[0].status = TaskStepStatus::Running;
        let error = check_order(&task, 2).unwrap_err().to_string();
        assert!(error.contains("Add the store"), "{error}");
    }

    #[test]
    fn hints_show_the_short_commit_and_next_step() {
        let task = task();
        let hint = next_hint(&task, 1, Some("abcdef0123456789"));
        assert_eq!(
            hint,
            "Step 1 committed as abcdef0. This card is complete. End this turn; the next card starts automatically."
        );
        let mut done = task;
        done.steps[1].status = TaskStepStatus::Done;
        assert_eq!(
            next_hint(&done, 2, None),
            "All steps are done. End this turn with a short summary."
        );
    }

    fn git(root: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn initialized_repository(root: &Path) {
        git(root, &["init", "-b", "main"]);
        git(root, &["config", "user.name", "Test"]);
        git(root, &["config", "user.email", "test@example.com"]);
        std::fs::write(root.join("tracked.txt"), "initial\n").unwrap();
        git::commit_all(root, "Initial").unwrap();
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

    fn stored_task(store: &Store, workspace: &Path) -> String {
        let task = store
            .create_task(NewTask {
                id: "t1".into(),
                workspace: workspace.to_string_lossy().into_owned(),
                source_session_id: None,
                title: "Ship the queue".into(),
                plan: PlanDetails {
                    objective: "Ship it".into(),
                    changes: "Add cards".into(),
                    steps: vec![
                        PlanStep {
                            title: "Add the store".into(),
                            outcome: "Store works".into(),
                            files: Vec::new(),
                            components: Vec::new(),
                            depends_on: Vec::new(),
                            verification: "cargo test".into(),
                        },
                        PlanStep {
                            title: "Add the board".into(),
                            outcome: "Board renders".into(),
                            files: Vec::new(),
                            components: Vec::new(),
                            depends_on: vec![1],
                            verification: "pnpm test".into(),
                        },
                    ],
                    risks: Vec::new(),
                    questions: Vec::new(),
                },
                created_at: 1,
            })
            .unwrap();
        store
            .claim_task(&workspace.to_string_lossy(), &task.id, 2)
            .unwrap();
        store
            .attach_task_worktree(&task.id, &workspace.to_string_lossy(), Some("main"), 4)
            .unwrap();
        task.id
    }

    fn context(root: &Path) -> ToolContext {
        let (_handle, cancel) = crate::tools::CancelHandle::new();
        ToolContext {
            workspace: Workspace::new(root.to_str().unwrap()).unwrap(),
            cancel,
            access: Access::execute(),
            planning: None,
            plan_validation: None,
            plan_details: None,
            jobs: std::sync::Arc::new(crate::tools::jobs::JobRegistry::new()),
            session_id: "session".into(),
            window: "main".into(),
            spill_root: std::env::temp_dir().join("oaklet-task-step-spill"),
        }
    }

    #[tokio::test]
    async fn refuses_a_switched_or_detached_task_branch() {
        let root = temp_root("task-branch-check");
        initialized_repository(&root);
        let check =
            || crate::workspace::worktrees::validate_task_checkout(&root, &root, Some("main"));
        check().await.unwrap();
        git(&root, &["switch", "-c", "other"]);
        assert!(check().await.is_err());
        git(&root, &["switch", "--detach"]);
        assert!(check().await.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn done_commits_the_task_worktree_once() {
        let root = temp_root("task-step-tool");
        initialized_repository(&root);
        let store = Store::in_memory().unwrap();
        let task_id = stored_task(&store, &root);
        let ctx = context(&root);
        let tool = TaskStepTool {
            store: store.clone(),
            run: None,
            task_id: task_id.clone(),
            step: 1,
            app: None,
            window: "main".into(),
        };

        let started = tool
            .execute(&ctx, json!({ "step": 1, "status": "started" }))
            .await
            .unwrap();
        assert!(started.text.contains("Step 1 started"), "{}", started.text);
        assert_eq!(
            store.task_by_id(&task_id).unwrap().unwrap().steps[0].status,
            TaskStepStatus::Running
        );

        std::fs::write(root.join("step-one.txt"), "one\n").unwrap();
        let done = tool
            .execute(
                &ctx,
                json!({
                    "step": 1,
                    "status": "done",
                    "summary": "Added the store and verified it.",
                    "commit_subject": "feat(queue): persist card progress across restarts",
                }),
            )
            .await
            .unwrap();
        assert!(
            done.text.contains("next card starts automatically"),
            "{}",
            done.text
        );
        let finished = store.task_by_id(&task_id).unwrap().unwrap();
        assert_eq!(finished.steps[0].status, TaskStepStatus::Done);
        assert_eq!(
            finished.steps[0].summary.as_deref(),
            Some("Added the store and verified it.")
        );
        let sha = finished.steps[0]
            .clone()
            .commit_sha
            .expect("the step commit is recorded");
        assert_eq!(sha.len(), 40);
        assert!(
            done.text.contains(&sha[..7]),
            "{} did not contain {sha}",
            done.text
        );
        let message = std::process::Command::new("git")
            .args(["show", "-s", "--format=%B", "HEAD"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&message.stdout).trim(),
            format!(
                "feat(queue): persist card progress across restarts\n\nTask: {task_id}\nStep: 1/2"
            )
        );

        // A repeated done is idempotent and creates no second commit.
        let count = std::process::Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(&root)
            .output()
            .unwrap();
        let before = String::from_utf8_lossy(&count.stdout).trim().to_owned();
        let again = tool
            .execute(&ctx, json!({ "step": 1, "status": "done" }))
            .await
            .unwrap();
        assert!(again.text.contains("Step 1 committed"), "{}", again.text);
        let count = std::process::Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&count.stdout).trim(), before);

        // No changes in step 2 still completes without an empty commit.
        let second = TaskStepTool {
            store: store.clone(),
            run: None,
            task_id: task_id.clone(),
            step: 2,
            app: None,
            window: "main".into(),
        };
        let done = second
            .execute(
                &ctx,
                json!({
                    "step": 2,
                    "status": "done",
                    "note": "Read-only check",
                    "summary": "Checked the board without changing files.",
                    "commit_subject": "test(queue): verify board rendering",
                }),
            )
            .await
            .unwrap();
        assert!(done.text.contains("All steps are done"), "{}", done.text);
        let task = store.task_by_id(&task_id).unwrap().unwrap();
        assert_eq!(task.steps[1].status, TaskStepStatus::Done);
        assert_eq!(task.steps[1].commit_sha, None);

        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn rejects_out_of_order_steps_and_not_running_tasks() {
        let root = temp_root("task-step-order");
        initialized_repository(&root);
        let store = Store::in_memory().unwrap();
        let task_id = stored_task(&store, &root);
        let ctx = context(&root);
        let tool = TaskStepTool {
            store: store.clone(),
            run: None,
            task_id: task_id.clone(),
            step: 2,
            app: None,
            window: "main".into(),
        };

        let error = tool
            .execute(&ctx, json!({ "step": 2, "status": "started" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Complete these steps first"), "{error}");
        let error = tool
            .execute(&ctx, json!({ "step": 9, "status": "started" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("another card"), "{error}");

        store
            .settle_task(
                &task_id,
                TaskStatus::Paused,
                Some("Stopped."),
                crate::store::now_ms(),
            )
            .unwrap();
        let first = TaskStepTool {
            store: store.clone(),
            run: None,
            task_id: task_id.clone(),
            step: 1,
            app: None,
            window: "main".into(),
        };
        let error = first
            .execute(&ctx, json!({ "step": 1, "status": "started" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("not running"), "{error}");

        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn retries_a_failed_step_and_commits_it() {
        let root = temp_root("task-step-retry");
        initialized_repository(&root);
        let store = Store::in_memory().unwrap();
        let task_id = stored_task(&store, &root);
        let ctx = context(&root);
        let tool = TaskStepTool {
            store: store.clone(),
            run: None,
            task_id: task_id.clone(),
            step: 1,
            app: None,
            window: "main".into(),
        };

        tool.execute(&ctx, json!({ "step": 1, "status": "started" }))
            .await
            .unwrap();
        std::fs::write(root.join("step-one.txt"), "one\n").unwrap();
        tool.execute(
            &ctx,
            json!({
                "step": 1,
                "status": "done",
                "summary": "Added the store and verified it.",
                "commit_subject": "feat(queue): persist card progress across restarts",
            }),
        )
        .await
        .unwrap();

        let second = TaskStepTool {
            store: store.clone(),
            run: None,
            task_id: task_id.clone(),
            step: 2,
            app: None,
            window: "main".into(),
        };
        second
            .execute(
                &ctx,
                json!({ "step": 2, "status": "failed", "note": "Build failed" }),
            )
            .await
            .unwrap();
        let failed = store.task_by_id(&task_id).unwrap().unwrap();
        assert_eq!(failed.steps[1].status, TaskStepStatus::Failed);

        let retried = second
            .execute(&ctx, json!({ "step": 2, "status": "started" }))
            .await
            .unwrap();
        assert!(retried.text.contains("Step 2 started"), "{}", retried.text);
        std::fs::write(root.join("step-two.txt"), "two\n").unwrap();
        let done = second
            .execute(
                &ctx,
                json!({
                    "step": 2,
                    "status": "done",
                    "summary": "Added the board and verified it.",
                    "commit_subject": "feat(queue): show card progress on the board",
                }),
            )
            .await
            .unwrap();
        assert!(done.text.contains("All steps are done"), "{}", done.text);
        let task = store.task_by_id(&task_id).unwrap().unwrap();
        assert_eq!(task.steps[0].status, TaskStepStatus::Done);
        assert_eq!(task.steps[1].status, TaskStepStatus::Done);
        assert!(task.steps[1].commit_sha.is_some());
        assert!(store.all_steps_done(&task_id).unwrap());

        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn rejects_invalid_completion_and_failure_details() {
        let root = temp_root("task-step-handoff");
        initialized_repository(&root);
        let store = Store::in_memory().unwrap();
        let task_id = stored_task(&store, &root);
        let ctx = context(&root);
        let first = TaskStepTool {
            store: store.clone(),
            run: None,
            task_id: task_id.clone(),
            step: 1,
            app: None,
            window: "main".into(),
        };
        let before = head_sha(&root);
        std::fs::write(root.join("step-one.txt"), "one\n").unwrap();
        let too_long = "x".repeat(801);

        for summary in [None, Some(""), Some("   "), Some(too_long.as_str())] {
            let error = match first
                .execute(
                    &ctx,
                    json!({ "step": 1, "status": "done", "summary": summary }),
                )
                .await
            {
                Ok(_) => panic!("done must reject a missing or invalid summary"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains("summary"), "{error}");
            assert_eq!(head_sha(&root), before);
            assert_ne!(
                store.task_by_id(&task_id).unwrap().unwrap().steps[0].status,
                TaskStepStatus::Done
            );
        }

        for note in [None, Some(""), Some("   "), Some(too_long.as_str())] {
            let error = match first
                .execute(&ctx, json!({ "step": 1, "status": "failed", "note": note }))
                .await
            {
                Ok(_) => panic!("failed must reject a missing or invalid note"),
                Err(error) => error.to_string(),
            };
            assert!(error.contains("note"), "{error}");
            assert_ne!(
                store.task_by_id(&task_id).unwrap().unwrap().steps[0].status,
                TaskStepStatus::Failed
            );
        }

        let long_subject = "字".repeat(MAX_COMMIT_SUBJECT_CHARS + 1);
        for subject in [
            None,
            Some("  "),
            Some("two\nlines"),
            Some(long_subject.as_str()),
        ] {
            let error = first
                .execute(
                    &ctx,
                    json!({
                        "step": 1,
                        "status": "done",
                        "summary": "Added the store and verified it.",
                        "commit_subject": subject,
                    }),
                )
                .await
                .unwrap_err();
            assert!(error.to_string().contains("commit_subject"), "{error}");
            assert_eq!(head_sha(&root), before);
        }

        first
            .execute(
                &ctx,
                json!({
                    "step": 1,
                    "status": "done",
                    "summary": "Added the store and verified it.",
                    "commit_subject": "feat(queue): persist card progress across restarts",
                }),
            )
            .await
            .unwrap();
        assert_ne!(head_sha(&root), before);

        std::fs::remove_dir_all(root).ok();
    }

    #[tokio::test]
    async fn rejects_a_step_from_another_card_run() {
        let root = temp_root("task-step-other-card");
        let store = Store::in_memory().unwrap();
        let ctx = context(&root);
        let tool = TaskStepTool {
            store,
            run: None,
            task_id: "t1".into(),
            step: 1,
            app: None,
            window: "main".into(),
        };

        let error = tool
            .execute(&ctx, json!({ "step": 2, "status": "started" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("another card"), "{error}");
        std::fs::remove_dir_all(root).ok();
    }
}
