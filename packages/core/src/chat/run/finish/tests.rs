use super::*;
use crate::AppConfig;
use crate::agent::Usage;
use crate::chat::{RunHandle, SendMode, test_support::state};
use crate::compaction::test_support::user;
use crate::store::{NewTask, NewUserTurn, PlanDetails, PlanStep, TaskStatus, TaskStepStatus};
use crate::tools::CancelHandle;
use crate::tools::{ArchitectureImpact, Assessment, Intent, ProcessOutcome};

fn task_plan() -> PlanDetails {
    PlanDetails {
        objective: "Ship it".into(),
        changes: "Add the queue".into(),
        steps: vec![
            PlanStep {
                title: "First".into(),
                outcome: "First works".into(),
                files: Vec::new(),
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
        risks: Vec::new(),
        questions: Vec::new(),
    }
}

fn queued_task(
    store: &crate::store::Store,
    workspace: &str,
    id: &str,
    plan: PlanDetails,
) -> String {
    let task = store
        .create_task(NewTask {
            id: id.into(),
            workspace: workspace.into(),
            source_session_id: None,
            title: "Ship the queue".into(),
            plan,
            created_at: 1,
        })
        .unwrap();
    store.claim_task(workspace, &task.id, 2).unwrap();
    store
        .attach_task_worktree(&task.id, workspace, Some("main"), 4)
        .unwrap();
    task.id
}

fn finish_step(store: &crate::store::Store, task_id: &str, step: u64) {
    store.start_task_step(task_id, step, None, 10).unwrap();
    store
        .finish_task_step(task_id, step, None, None, "Done", 11)
        .unwrap();
}

fn initialized_repository(root: &std::path::Path) {
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Test"],
        vec!["config", "user.email", "test@example.com"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(root)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }
    std::fs::write(root.join("tracked.txt"), "initial\n").unwrap();
    crate::workspace::git::commit_all(root, "Initial").unwrap();
}

fn prepare_card(state: &crate::SharedState, task: &str) -> PreparedRun {
    let (cancel_handle, cancel) = CancelHandle::new();
    prepare_run(
        state,
        "test",
        "card",
        RunTrigger::Task,
        AppConfig::default(),
        RunInput::Direct(card_message("Implement the card.")),
        cancel,
        cancel_handle,
        Some(task.into()),
        Some(1),
        None,
    )
    .unwrap()
    .unwrap()
}

fn card_message(text: &str) -> NewUserTurn {
    NewUserTurn {
        message: user(text),
        display: Some(json!({"text": text})),
        title: None,
    }
}

#[tokio::test]
async fn a_card_commits_only_after_its_steers_have_been_presented_and_reported() {
    use crate::tools::{Tool, ToolContext, Workspace};

    let (state, store, root) = state(AppConfig::default());
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    initialized_repository(&checkout);
    let workspace = checkout.to_str().unwrap();
    let task = queued_task(&store, workspace, "t", task_plan());
    store.claim_step(&task, 1, 5).unwrap();
    store
        .create_task_card_session("card", workspace, 6)
        .unwrap();
    store.set_step_session(&task, 1, "card").unwrap();
    let PreparedRun {
        ctx,
        mut messages,
        cancel,
        ..
    } = prepare_card(&state, &task);
    let tool = crate::tools::task::TaskStepTool {
        store: store.clone(),
        run: Some(ctx.clone()),
        task_id: task.clone(),
        step: 1,
        app: None,
        window: "test".into(),
    };
    let tool_context = ToolContext {
        workspace: Workspace::new(workspace).unwrap(),
        cancel,
        access: ctx.access().clone(),
        planning: None,
        plan_validation: None,
        plan_details: None,
        jobs: ctx.jobs(),
        session_id: "card".into(),
        window: "test".into(),
        spill_root: root.join("spill"),
    };
    let text = "Also preserve the existing setting.";
    let (_, item) = state
        .chat
        .send_card_steer("card", "test", text, card_message(text))
        .unwrap();
    let seq = item["seq"].as_i64().unwrap();
    let done = json!({
        "status": "done",
        "step": 1,
        "summary": "Kept and verified the setting.",
        "commit_subject": "fix(settings): preserve the existing setting",
    });
    std::fs::write(checkout.join("change.txt"), "change\n").unwrap();
    let failed = tool.execute(&tool_context, done.clone()).await.unwrap_err();
    assert!(failed.to_string().contains("new steer"));
    assert!(
        crate::workspace::git::status_porcelain(&checkout)
            .unwrap()
            .contains("?? change.txt")
    );

    let steers = ctx.card_steers().unwrap();
    assert!(crate::chat::include_card_steers(&mut messages, &steers));
    assert!(!crate::chat::include_card_steers(&mut messages, &steers));
    ctx.presented_card_steers(&steers);
    let failed = tool.execute(&tool_context, done.clone()).await.unwrap_err();
    assert!(failed.to_string().contains("steer_results"));

    let mut done = done;
    done["steer_results"] =
        json!([{"id": seq, "result": "Kept the existing setting and checked its value."}]);
    ctx.begin_card_commit(&[seq].into_iter().collect(), &tool_context.cancel)
        .unwrap();
    let Err(rejected) = state
        .chat
        .send_card_steer("card", "test", "late", card_message("late")) else {
        panic!("A card must reject new steer while committing");
    };
    assert!(rejected.contains("finishing"));
    tool.execute(&tool_context, done).await.unwrap();
    assert!(
        state
            .chat
            .send_card_steer("card", "test", "late", card_message("late"))
            .is_err()
    );
    assert_eq!(ctx.card_steers().unwrap().len(), 1);
    assert_eq!(
        store.task_by_id(&task).unwrap().unwrap().steps[0].status,
        TaskStepStatus::Done
    );
    ctx.finish_done(messages).await;
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_card_replays_durable_steers_after_interruption_and_job_notices_do_not_wake_it() {
    let (state, store, root) = state(AppConfig::default());
    let workspace = root.to_str().unwrap();
    let task = queued_task(&store, workspace, "t", task_plan());
    store.claim_step(&task, 1, 5).unwrap();
    store
        .create_task_card_session("card", workspace, 6)
        .unwrap();
    store.set_step_session(&task, 1, "card").unwrap();
    let run = prepare_card(&state, &task);
    let text = "Do not remove the old setting.";
    state
        .chat
        .send_card_steer("card", "test", text, card_message(text))
        .unwrap();
    drop(run);
    drop(state);

    let reopened = crate::chat::ChatState::open(&root.join("oaklet.db")).unwrap();
    reopened
        .store()
        .recover_interrupted_tasks(store::now_ms())
        .unwrap();
    let steers = reopened.store().card_steers("card").unwrap();
    assert_eq!(steers.len(), 1);
    assert!(steers[0].1.to_string().contains(text));
    assert_eq!(
        store.task_by_id(&task).unwrap().unwrap().status,
        TaskStatus::Paused
    );
    let notice = crate::chat::notices::record_card_job(&reopened, "card", crate::chat::JobNotice {
        message: json!({"role": "user", "content": [{"type": "text", "text": "Job finished."}]}),
    }).unwrap();
    assert_eq!(notice["tone"], "muted");
    assert!(!reopened.has_live_run("card"));
    assert!(reopened.take_notices("card").is_empty());
    for trigger in [RunTrigger::User, RunTrigger::Arch, RunTrigger::Notice] {
        assert!(
            super::super::card::guard_run(reopened.store(), "card", trigger, None, None).is_err()
        );
    }
    let window = reopened
        .store()
        .get_session_window("card", None, store::PAGE_EVENTS)
        .unwrap()
        .unwrap();
    assert!(
        reopened
            .view(window)
            .items
            .iter()
            .any(|item| item["text"] == "Job finished.")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn repairs_pending_events_for_unanswered_tool_calls() {
    let mut pending = vec![
        EventPayload::Message {
            message: json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    { "id": "a", "type": "function", "function": { "name": "read_file", "arguments": "{}" } },
                    { "id": "b", "type": "function", "function": { "name": "read_file", "arguments": "{}" } },
                ],
            }),
            display: Some(json!({ "runId": "r1" })),
        },
        EventPayload::Message {
            message: json!({ "role": "tool", "tool_call_id": "a", "content": "" }),
            display: Some(json!({
                "runId": "r1",
                "name": "read_file",
                "pending": true,
            })),
        },
    ];

    close_incomplete_tool_calls(&mut pending, "r1");
    assert_eq!(pending.len(), 3);
    let EventPayload::Message { message, display } = &pending[1] else {
        panic!("expected a tool message");
    };
    assert!(
        message["content"]
            .as_str()
            .is_some_and(|text| text.contains("unknown"))
    );
    assert_eq!(
        display
            .as_ref()
            .and_then(|display| display.get("pending"))
            .and_then(serde_json::Value::as_bool),
        None
    );
    let EventPayload::Message { message, .. } = &pending[2] else {
        panic!("expected a synthetic tool result");
    };
    assert_eq!(message["tool_call_id"], "b");
}

#[tokio::test]
async fn reasoning_time_is_saved_for_completed_and_interrupted_replies() {
    for status in ["done", "stopped", "error"] {
        let (state, store, root) = state(AppConfig::default());
        store.create_session("s", "/tmp", 1).unwrap();
        let request = user("hi");
        let started = store
            .begin_run(
                "s",
                "r",
                &NewUserTurn {
                    message: request.clone(),
                    display: None,
                    title: None,
                },
                2,
            )
            .unwrap();
        let ctx = RunContext::without_window(state, "s", "r", started);
        ctx.reasoning("thinking");
        ctx.reasoning(" more");
        let mut messages = vec![request];
        if status == "done" {
            ctx.delta("answer");
            messages.push(ctx.record_message(
                json!({
                    "role": "assistant", "content": "answer", "reasoning_content": "thinking more",
                }),
                None,
            ));
            ctx.finish_done(messages).await;
        } else if status == "stopped" {
            ctx.finish_stopped(messages).await;
        } else {
            ctx.finish_error(messages, "failed").await;
        }
        let saved = store.get_session("s").unwrap().unwrap();
        let display = saved
            .events
            .iter()
            .find_map(|event| match &event.payload {
                crate::store::EventPayload::Message { message, display }
                    if message["reasoning_content"] == "thinking more" =>
                {
                    display.as_ref()
                }
                _ => None,
            })
            .unwrap();
        assert!(
            display["reasoningDurationMs"].as_u64().is_some(),
            "{status}"
        );
        let (model, _) = store.context_snapshot("s").unwrap();
        assert!(model.last().unwrap().get("reasoningDurationMs").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[tokio::test]
async fn a_panicking_agent_settles_the_run_as_an_error() {
    let (state, store, root) = state(AppConfig::default());
    store.create_session("s", "/tmp", 1).unwrap();
    let request = user("hi");
    let started = store
        .begin_run(
            "s",
            "r",
            &NewUserTurn {
                message: request.clone(),
                display: None,
                title: None,
            },
            2,
        )
        .unwrap();
    let ctx = RunContext::without_window(state, "s", "r", started);

    crate::chat::settle_on_panic(async { panic!("boom") }, ctx, vec![request]).await;

    let saved = store.get_session("s").unwrap().unwrap();
    assert!(saved.events.iter().any(|event| matches!(
        &event.payload,
        crate::store::EventPayload::Notice { tone, text }
            if tone == "error" && text.contains("boom")
    )));
    // The run is terminal, so there is no stale running row to interrupt.
    assert_eq!(store.interrupt_stale_runs(10, &json!({})).unwrap(), 0);
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn a_finished_run_saves_the_usage_accumulated_across_steps() {
    let (state, store, root) = state(AppConfig::default());
    store.create_session("s", "/tmp", 1).unwrap();
    let request = user("hi");
    let started = store
        .begin_run(
            "s",
            "r",
            &NewUserTurn {
                message: request.clone(),
                display: None,
                title: None,
            },
            2,
        )
        .unwrap();
    let ctx = RunContext::without_window(state, "s", "r", started);
    ctx.record_usage(Some(Usage {
        prompt_tokens: 100,
        completion_tokens: 5,
        cache_hit_tokens: 60,
        cache_miss_tokens: 40,
    }));
    ctx.record_usage(Some(Usage {
        prompt_tokens: 200,
        completion_tokens: 10,
        cache_hit_tokens: 50,
        cache_miss_tokens: 150,
    }));
    assert_eq!(
        ctx.usage(),
        store::RunUsage {
            prompt_tokens: 300,
            completion_tokens: 15,
            cache_hit_tokens: 110,
            cache_miss_tokens: 190,
            steps: 2,
            last_prompt_tokens: 200,
            last_completion_tokens: 10,
            last_cache_hit_tokens: 50,
            last_cache_miss_tokens: 150,
        }
    );
    ctx.finish_done(vec![request]).await;

    assert!(store.get_session("s").unwrap().is_some());
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn a_command_outcome_is_saved_with_the_tool_message() {
    let (state, store, root) = state(AppConfig::default());
    store.create_session("s", "/tmp", 1).unwrap();
    let request = user("run the tests");
    let started = store
        .begin_run(
            "s",
            "r",
            &NewUserTurn {
                message: request.clone(),
                display: None,
                title: None,
            },
            2,
        )
        .unwrap();
    let ctx = RunContext::without_window(state, "s", "r", started);
    ctx.tool_start("c1", "run_command", "cargo test", &[]);
    ctx.tool_result(
        "c1",
        false,
        "Exit code 101.\nfailed",
        &[],
        Some(&ProcessOutcome::Exited { code: 101 }),
    );
    ctx.finish_done(vec![request]).await;

    let saved = store.get_session("s").unwrap().unwrap();
    let display = saved
        .events
        .iter()
        .find_map(|event| match &event.payload {
            crate::store::EventPayload::Message { message, display }
                if message["tool_call_id"] == "c1" =>
            {
                display.as_ref()
            }
            _ => None,
        })
        .expect("the tool result should be saved");
    assert_eq!(display["ok"], false);
    assert_eq!(display["outcome"]["kind"], "exited");
    assert_eq!(display["outcome"]["code"], 101);
    std::fs::remove_dir_all(root).ok();
}

fn live_run() -> (RunContext, store::Store, std::path::PathBuf) {
    let (state, store, root) = state(AppConfig::default());
    store.create_session("s", "/tmp", 1).unwrap();
    let started = store
        .begin_run(
            "s",
            "r",
            &NewUserTurn {
                message: user("hi"),
                display: None,
                title: None,
            },
            2,
        )
        .unwrap();
    let ctx = RunContext::without_window(state, "s", "r", started);
    let (cancel, _cancel) = CancelHandle::new();
    ctx.state.chat.live().runs.insert(
        "r".into(),
        RunHandle {
            session_id: "s".into(),
            window: "test".into(),
            cancel,
            send_pending_on_stop: false,
            card_input: None,
            view: ctx.view.clone(),
        },
    );
    (ctx, store, root)
}

#[tokio::test]
async fn a_planning_turn_records_a_pending_plan() {
    let (ctx, store, root) = live_run();
    ctx.access().assess(Assessment {
        intent: Intent::Evaluate,
        impact: ArchitectureImpact::Confirmed,
    });
    let validation = store::PlanValidation {
        status: store::PlanValidationStatus::Verified,
        valid: true,
        model_root: "architecture".into(),
        include_ignored: false,
        source_digest: "abc".into(),
        diff_id: Some("worker".into()),
        dsl: "diff worker 'Worker' {}".into(),
        diff: None,
        diagnostics: Vec::new(),
        warnings: Vec::new(),
        overlaps: Vec::new(),
        error: None,
    };
    *ctx.plan_validation
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(validation.clone());
    let details = store::PlanDetails {
        objective: "Add a worker".into(),
        changes: "Introduce a queue.".into(),
        steps: vec![store::PlanStep {
            title: "Add the queue".into(),
            outcome: "Jobs can be enqueued.".into(),
            files: vec!["src/queue.rs".into()],
            components: vec!["api.queue".into()],
            depends_on: Vec::new(),
            verification: "cargo test queue".into(),
        }],
        risks: vec!["Delivery is at least once.".into()],
        questions: Vec::new(),
    };
    *ctx.plan_details
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(details.clone());
    ctx.record_message(
        json!({"role":"assistant", "content":"1. Add the worker."}),
        None,
    );
    ctx.finish_done(Vec::new()).await;

    let session = store.get_session("s").unwrap().unwrap();
    let plan = session
        .events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::Plan {
                version,
                status,
                steps,
                details,
                validation,
            } => Some((
                *version,
                *status,
                steps.clone(),
                details.clone(),
                validation.clone(),
            )),
            _ => None,
        })
        .unwrap();
    assert_eq!(plan.0, 1);
    assert_eq!(plan.1, store::PlanStatus::Pending);
    assert_eq!(plan.2, "1. Add the worker.");
    assert_eq!(plan.3.as_deref(), Some(&details));
    assert_eq!(plan.4.as_deref(), Some(&validation));
    assert_eq!(
        store.plan_state("s").unwrap(),
        store::PlanState {
            latest: Some(1),
            pending: true,
            requires_validation: true,
        }
    );
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn architecture_plans_and_revisions_cannot_skip_validation() {
    let (ctx, store, root) = live_run();
    ctx.access().assess(Assessment {
        intent: Intent::Implement,
        impact: ArchitectureImpact::Confirmed,
    });
    ctx.record_message(json!({"role":"assistant", "content":"Add a worker."}), None);
    ctx.finish_done(Vec::new()).await;

    let turn = NewUserTurn {
        message: user("revise"),
        display: None,
        title: None,
    };
    let plan = store.latest_plan("s").unwrap().unwrap();
    assert_eq!(
        plan.validation.unwrap().status,
        store::PlanValidationStatus::Required
    );
    assert!(store.begin_plan_run("s", "skip", &turn, 1, 3).is_err());

    let started = store.begin_run("s", "revision", &turn, 4).unwrap();
    let revision = RunContext::without_window(ctx.state.clone(), "s", "revision", started);
    revision.access().assess(Assessment {
        intent: Intent::Revise,
        impact: ArchitectureImpact::None,
    });
    revision.record_message(
        json!({"role":"assistant", "content":"Update the worker steps."}),
        None,
    );
    revision.finish_done(Vec::new()).await;
    let plan = store.latest_plan("s").unwrap().unwrap();
    assert_eq!(plan.version, 2);
    assert_eq!(
        plan.validation.unwrap().status,
        store::PlanValidationStatus::Required
    );
    assert!(store.begin_plan_run("s", "skip", &turn, 2, 5).is_err());
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn a_direct_implementation_turn_records_no_plan() {
    let (ctx, store, root) = live_run();
    ctx.access().assess(Assessment {
        intent: Intent::Implement,
        impact: ArchitectureImpact::None,
    });
    ctx.record_message(json!({"role":"assistant", "content":"done"}), None);
    ctx.finish_done(Vec::new()).await;

    let session = store.get_session("s").unwrap().unwrap();
    assert!(
        !session
            .events
            .iter()
            .any(|event| matches!(event.payload, EventPayload::Plan { .. }))
    );
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_live_view_stays_running_until_the_transcript_write_completes() {
    let (mut ctx, _store, root) = live_run();
    let gate = Arc::new(super::super::FinishGate::default());
    ctx.finish_gate = Some(gate.clone());
    let finishing = {
        let ctx = ctx.clone();
        tokio::spawn(async move { ctx.finish_done(Vec::new()).await })
    };
    gate.wait_until_reached();
    assert!(ctx.view.lock().unwrap().running);
    gate.release();
    finishing.await.unwrap();
    assert!(!ctx.view.lock().unwrap().running);
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn finishing_twice_saves_the_reply_and_settles_the_run_only_once() {
    let (ctx, store, root) = live_run();
    ctx.record_message(json!({"role":"assistant", "content":"answer"}), None);
    ctx.finish_done(Vec::new()).await;
    let saved = store.get_session("s").unwrap().unwrap();
    assert_eq!(saved.events.len(), 2);
    assert!(ctx.state.chat.live().runs.is_empty());
    assert!(!ctx.view.lock().unwrap().running);

    ctx.finish_error(Vec::new(), "late failure").await;
    assert_eq!(
        store.get_session("s").unwrap().unwrap().events,
        saved.events
    );
    assert!(ctx.state.chat.live().unsaved.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn a_failed_finish_keeps_the_partial_reply_until_its_window_drains() {
    let (ctx, store, root) = live_run();
    let blocker = rusqlite::Connection::open(root.join("oaklet.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    ctx.delta("partial answer");
    ctx.finish_stopped(Vec::new()).await;
    assert!(ctx.state.chat.live().runs.is_empty());
    assert!(ctx.state.chat.live().unsaved.contains_key("r"));
    let view = ctx.view.lock().unwrap().clone();
    assert!(!view.running);
    assert!(
        view.items
            .iter()
            .any(|item| item["text"] == "partial answer")
    );
    assert_eq!(store.get_session("s").unwrap().unwrap().events.len(), 1);
    blocker.execute_batch("ROLLBACK").unwrap();

    ctx.state.chat.drain(Some("another-window")).await.unwrap();
    assert!(ctx.state.chat.live().unsaved.contains_key("r"));
    ctx.state.chat.drain(Some("test")).await.unwrap();
    assert!(ctx.state.chat.live().unsaved.is_empty());
    let saved = store.get_session("s").unwrap().unwrap();
    assert_eq!(
        saved
            .events
            .iter()
            .filter(|event| matches!(
                &event.payload, EventPayload::Message { message, .. }
                    if message["content"] == "partial answer"
            ))
            .count(),
        1
    );
    ctx.state.chat.drain(None).await.unwrap();
    assert_eq!(
        store.get_session("s").unwrap().unwrap().events,
        saved.events
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn queue_message(ctx: &RunContext, text: &str) {
    let (message, display, _) =
        crate::chat::input::build_user_turn(text, &[], &ctx.state.spill_root, &ctx.session_id)
            .unwrap();
    let turn = NewUserTurn {
        message,
        display: Some(display),
        title: None,
    };
    let queued = ctx
        .state
        .chat
        .enqueue_input(
            &ctx.session_id,
            "test",
            SendMode::Steer.with_mentions(text),
            format!("pending-{text}"),
            turn,
            |_| {},
        )
        .unwrap();
    assert!(queued.is_ok());
}

#[tokio::test]
async fn a_removed_queue_message_never_starts_a_turn() {
    let (ctx, store, root) = live_run();
    queue_message(&ctx, "/queue remove me");
    queue_message(&ctx, "/queue keep me");
    let chat = &ctx.state.chat;
    let pending = chat.pending_views("s");
    let revision = chat.live_view("s").unwrap().pending_revision;

    assert!(chat.remove_pending("s", &pending[0].id));
    assert!(!chat.remove_pending("s", &pending[0].id));
    let live = chat.live_view("s").unwrap();
    assert_eq!(live.pending.len(), 1);
    assert_eq!(live.pending[0].id, pending[1].id);
    assert!(live.pending_revision > revision);
    assert!(chat.remove_pending("s", &pending[1].id));

    ctx.finish_done(Vec::new()).await;
    assert!(chat.pending_views("s").is_empty());
    assert_eq!(store.get_session("s").unwrap().unwrap().turns, 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn queued_input_survives_write_failures_until_its_own_turn_commits() {
    let (ctx, store, root) = live_run();
    let first = "/queue /arch plan the worker change";
    queue_message(&ctx, first);
    queue_message(&ctx, "second");

    let blocker = rusqlite::Connection::open(root.join("oaklet.db")).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    ctx.finish_done(Vec::new()).await;
    assert!(ctx.state.chat.live().unsaved.contains_key("r"));
    assert!(ctx.state.chat.live().runs.is_empty());
    assert_eq!(ctx.state.chat.pending_views("s").len(), 2);
    assert_eq!(store.get_session("s").unwrap().unwrap().turns, 1);
    blocker.execute_batch("ROLLBACK").unwrap();
    assert!(ctx.prepare_resume("/tmp").is_err());
    ctx.state.chat.drain(Some("test")).await.unwrap();

    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(ctx.prepare_resume("/tmp").is_err());
    assert_eq!(ctx.state.chat.pending_views("s").len(), 2);
    assert_eq!(store.get_session("s").unwrap().unwrap().turns, 1);
    blocker.execute_batch("ROLLBACK").unwrap();

    let revision = ctx.state.chat.live().pending_revision;
    let next = ctx.prepare_resume("/tmp").unwrap().unwrap();
    assert!(next.ctx.access().planning_only());
    assert_eq!(
        next.messages.last().unwrap()["content"],
        "/arch plan the worker change"
    );
    let view = next.ctx.view.lock().unwrap();
    assert_eq!(view.pending.len(), 1);
    assert_eq!(view.pending[0].text, "second");
    assert!(view.pending_revision > revision);
    assert_eq!(view.items.last().unwrap()["text"], first);
    assert_eq!(store.get_session("s").unwrap().unwrap().turns, 2);
    drop(view);
    let claimed_id = format!("pending-{first}");
    assert!(!ctx.state.chat.remove_pending("s", &claimed_id));
    assert!(ctx.prepare_resume("/tmp").is_err());
    assert_eq!(ctx.state.chat.pending_views("s")[0].text, "second");
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn a_failed_automatic_turn_does_not_start_another() {
    let (mut ctx, store, root) = live_run();
    ctx.auto_resume = true;
    queue_message(&ctx, "leftover");
    ctx.finish_error(Vec::new(), "provider error").await;
    assert!(
        ctx.state.chat.pending_views("s").is_empty(),
        "an automatic retry must not loop after another error"
    );
    assert_eq!(store.get_session("s").unwrap().unwrap().turns, 1);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_steer_is_claimed_once_at_a_step_boundary() {
    let (ctx, _store, root) = live_run();
    queue_message(&ctx, "go left");
    assert!(ctx.has_pending_steer());

    let taken = ctx.take_steer_inputs();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].display["text"], "go left");
    assert!(!ctx.has_pending_steer());
    assert!(
        ctx.view
            .lock()
            .unwrap()
            .items
            .iter()
            .any(|item| item["kind"] == "user" && item["text"] == "go left")
    );
    assert!(ctx.take_steer_inputs().is_empty());
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn interrupting_sends_the_oldest_pending_message_in_a_new_turn() {
    let (ctx, store, root) = live_run();
    queue_message(&ctx, "first");
    queue_message(&ctx, "/queue second");
    let chat = &ctx.state.chat;

    let interrupted = chat
        .live()
        .stop_session("s", "test", true, Some("r"), || false);
    assert_eq!(interrupted.as_deref(), Some("r"));
    assert!(ctx.take_steer_inputs().is_empty());
    ctx.finish_stopped(Vec::new()).await;

    let next = chat.live_view("s").unwrap();
    assert!(next.running);
    assert_ne!(next.active_run_id.as_deref(), Some("r"));
    assert_eq!(next.items.last().unwrap()["text"], "first");
    assert_eq!(next.pending.len(), 1);
    assert_eq!(next.pending[0].text, "/queue second");
    assert_eq!(store.get_session("s").unwrap().unwrap().turns, 2);

    // A second Escape sent before the UI sees the new run targets the old one.
    let stale = chat
        .live()
        .stop_session("s", "test", true, Some("r"), || false);
    assert!(stale.is_none());
    assert_eq!(chat.pending_views("s").len(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn stopping_drops_the_queue_without_adding_a_turn() {
    let (ctx, store, root) = live_run();
    queue_message(&ctx, "late");
    let stopped = ctx
        .state
        .chat
        .live()
        .stop_session("s", "test", false, None, || false);
    assert_eq!(stopped.as_deref(), Some("r"));
    ctx.finish_stopped(Vec::new()).await;

    let saved = store.get_session("s").unwrap().unwrap();
    assert_eq!(saved.turns, 1);
    assert!(ctx.state.chat.pending_views("s").is_empty());
    assert!(!saved.events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::Message { message, .. } if message["content"] == "late"
    )));
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_done_card_starts_the_next_card_and_the_last_card_finishes_the_task() {
    let root = crate::tools::test_support::temp_root("task-settle-done");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let task_id = queued_task(&store, &workspace, "task", task_plan());
    finish_step(&store, &task_id, 1);

    let settlement = settle_card_run(&store, &task_id, Some(1), "done", None, None).unwrap();
    assert_eq!(
        settlement,
        CardSettlement {
            changed: true,
            next: Some((2, 0)),
        }
    );
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Running);
    assert_eq!(task.current_step, Some(2));

    finish_step(&store, &task_id, 2);
    let settlement = settle_card_run(&store, &task_id, Some(2), "done", None, None).unwrap();
    assert_eq!(
        settlement,
        CardSettlement {
            changed: true,
            next: None,
        }
    );
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Done);
    assert_eq!(task.error, None);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn done_card_with_leftover_changes_pauses_instead_of_advancing() {
    let root = crate::tools::test_support::temp_root("task-settle-dirty");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let mut plan = task_plan();
    plan.steps.truncate(1);
    let task_id = queued_task(&store, &workspace, "task", plan);
    finish_step(&store, &task_id, 1);
    std::fs::write(root.join("left-behind.txt"), "dirty\n").unwrap();

    let settlement = settle_card_run(&store, &task_id, Some(1), "done", None, None).unwrap();
    assert_eq!(settlement.next, None);
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(
        task.error.as_deref(),
        Some("Uncommitted changes remain after the card commit.")
    );
    assert_eq!(task.steps[0].status, TaskStepStatus::Done);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn pauses_a_task_that_ended_early_and_fails_its_running_card() {
    let root = crate::tools::test_support::temp_root("task-settle-paused");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let task_id = queued_task(&store, &workspace, "task", task_plan());
    finish_step(&store, &task_id, 1);
    store.start_task_step(&task_id, 2, None, 30).unwrap();

    let settlement = settle_card_run(&store, &task_id, Some(2), "stopped", None, None).unwrap();
    assert!(settlement.changed);
    assert_eq!(settlement.next, None);
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(task.error.as_deref(), Some("Stopped."));
    assert_eq!(task.steps[1].status, TaskStepStatus::Failed);
    assert_eq!(task.steps[1].note.as_deref(), Some("Stopped."));

    let second =
        settle_card_run(&store, &task_id, Some(2), "done", None, Some("disk full")).unwrap();
    assert!(
        !second.changed,
        "an already paused task is not settled twice"
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn pauses_a_task_with_the_run_error() {
    let root = crate::tools::test_support::temp_root("task-settle-error");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let task_id = queued_task(&store, &workspace, "task", task_plan());
    finish_step(&store, &task_id, 1);
    store.start_task_step(&task_id, 2, None, 30).unwrap();

    assert!(
        settle_card_run(
            &store,
            &task_id,
            Some(2),
            "error",
            Some("The provider is unavailable."),
            None,
        )
        .unwrap()
        .changed
    );
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(task.error.as_deref(), Some("The provider is unavailable."));
    assert_eq!(task.steps[0].status, TaskStepStatus::Done);
    assert_eq!(task.steps[1].status, TaskStepStatus::Failed);
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_save_failure_pauses_even_a_fully_completed_task() {
    let root = crate::tools::test_support::temp_root("task-settle-save");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let task_id = queued_task(&store, &workspace, "task", task_plan());
    finish_step(&store, &task_id, 1);
    finish_step(&store, &task_id, 2);

    assert!(
        settle_card_run(
            &store,
            &task_id,
            Some(2),
            "done",
            None,
            Some("database is locked"),
        )
        .unwrap()
        .changed
    );
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert!(
        task.error
            .as_deref()
            .is_some_and(|error| error.contains("database is locked")),
        "{:?}",
        task.error
    );
    assert_eq!(
        task.steps[1].status,
        TaskStepStatus::Done,
        "a save failure must not roll a done card back to failed"
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_done_run_without_a_done_card_fails_the_card() {
    let root = crate::tools::test_support::temp_root("task-settle-not-done");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let task_id = queued_task(&store, &workspace, "task", task_plan());
    store.start_task_step(&task_id, 1, None, 10).unwrap();

    let settlement = settle_card_run(&store, &task_id, Some(1), "done", None, None).unwrap();
    assert_eq!(settlement.next, None);
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(task.steps[0].status, TaskStepStatus::Failed);
    assert!(
        task.steps[0]
            .note
            .as_deref()
            .is_some_and(|note| note.contains("before the current task card")),
        "{:?}",
        task.steps[0].note
    );
    std::fs::remove_dir_all(root).ok();
}

#[test]
fn a_stopped_run_keeps_a_done_card_and_pauses_the_task() {
    let root = crate::tools::test_support::temp_root("task-settle-stopped-done");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let task_id = queued_task(&store, &workspace, "task", task_plan());
    finish_step(&store, &task_id, 1);

    let settlement = settle_card_run(&store, &task_id, Some(1), "stopped", None, None).unwrap();
    assert_eq!(settlement.next, None);
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(task.steps[0].status, TaskStepStatus::Done);
    assert_eq!(task.steps[0].summary.as_deref(), Some("Done"));
    std::fs::remove_dir_all(root).ok();
}

#[tokio::test]
async fn stop_during_a_done_runs_settlement_prevents_the_next_card_claim() {
    let (state, store, root) = state(AppConfig::default());
    let checkout = root.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    initialized_repository(&checkout);
    let workspace = checkout.to_str().unwrap();
    let task_id = queued_task(&store, workspace, "t", task_plan());
    store.claim_step(&task_id, 1, 5).unwrap();
    store
        .create_task_card_session("card", workspace, 6)
        .unwrap();
    store.set_step_session(&task_id, 1, "card").unwrap();
    let run = prepare_card(&state, &task_id);
    finish_step(&store, &task_id, 1);

    // The run has chosen its terminal outcome but still owns its live handle.
    let stopped = crate::chat::stop_task_now(&state, "test", workspace, &task_id).unwrap();
    assert!(run.cancel.is_cancelled());
    run.ctx.finish_done(run.messages).await;
    let next_claim = store.claim_step(&task_id, 2, 20).unwrap();
    let task = store.task_by_id(&task_id).unwrap().unwrap();

    std::fs::remove_dir_all(root).ok();
    assert_eq!(stopped.status, TaskStatus::Paused);
    assert!(
        matches!(next_claim, store::StepClaim::NotRunning),
        "{next_claim:?}"
    );
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(task.error.as_deref(), Some("Stopped."));
    assert_eq!(task.steps[0].status, TaskStepStatus::Done);
    assert_eq!(task.steps[1].attempt, 0);
}

#[tokio::test]
async fn stop_during_a_card_commit_preserves_the_commit_and_pauses_the_task() {
    let (state, store, root) = state(AppConfig::default());
    let workspace = root.to_str().unwrap();
    let task_id = queued_task(&store, workspace, "t", task_plan());
    store.claim_step(&task_id, 1, 5).unwrap();
    store
        .create_task_card_session("card", workspace, 6)
        .unwrap();
    store.set_step_session(&task_id, 1, "card").unwrap();
    let run = prepare_card(&state, &task_id);
    run.ctx
        .begin_card_commit(&Default::default(), &run.cancel)
        .unwrap();

    let stopped = crate::chat::stop_task_now(&state, "test", workspace, &task_id).unwrap();
    assert_eq!(stopped.status, TaskStatus::Running);
    assert!(run.cancel.is_cancelled());
    store
        .finish_task_step(&task_id, 1, Some("card-commit"), None, "Done", 11)
        .unwrap();
    run.ctx.finish_done(run.messages).await;
    let task = store.task_by_id(&task_id).unwrap().unwrap();

    std::fs::remove_dir_all(root).ok();
    assert_eq!(task.status, TaskStatus::Paused);
    assert_eq!(task.error.as_deref(), Some("Stopped."));
    assert_eq!(task.steps[0].commit_sha.as_deref(), Some("card-commit"));
    assert_eq!(task.steps[1].attempt, 0);
}

#[test]
fn a_run_without_a_card_identity_pauses_instead_of_guessing() {
    let root = crate::tools::test_support::temp_root("task-settle-no-card");
    initialized_repository(&root);
    let store = crate::store::Store::in_memory().unwrap();
    let workspace = root.to_string_lossy().into_owned();
    let task_id = queued_task(&store, &workspace, "task", task_plan());

    let settlement = settle_card_run(&store, &task_id, None, "done", None, None).unwrap();
    assert!(settlement.changed);
    let task = store.task_by_id(&task_id).unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Paused);
    assert!(
        task.error
            .as_deref()
            .is_some_and(|error| error.contains("did not record which card")),
        "{:?}",
        task.error
    );
    std::fs::remove_dir_all(root).ok();
}
