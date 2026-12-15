//! One agent turn: stream a reply, run its tools, repeat until the model stops
//! asking for them, then hand the transcript back through `ctx`.

pub(crate) mod approval;
#[cfg(test)]
mod bench;
mod messages;
mod model;
mod step;
mod tool_calls;
mod window;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::AppConfig;
use crate::chat::{RunContext, Tone};
use crate::economizer::guard::TurnGuard;
use crate::economizer::prefix;
use crate::shared::context::Meter;
use crate::tools::{Cancel, ToolContext, ToolRegistry, Workspace};
use crate::workspace::instructions::WorkspaceInstructions;

pub(crate) use messages::initial_messages;
pub(crate) use messages::{SystemPrompt, system_prompt};
use messages::{assistant_message, image_message, strip_system};
pub(crate) use model::{Usage, is_context_overflow, is_transient_status, retry_after};

#[derive(Default)]
struct ToolCall {
    id: String,
    name: String,
    arguments: String,
    extra_content: Option<Value>,
}

/// One turn. The backend already persisted the user message and registered the
/// run; this loop streams, executes tools, and finishes through `ctx`, which
/// writes the transcript and publishes the terminal event.
pub async fn run(mut config: AppConfig, input: Vec<Value>, cancel: Cancel, ctx: RunContext) {
    if cancel.is_cancelled() {
        ctx.finish_stopped(strip_system(&input)).await;
        return;
    }

    let client = match crate::shared::http::client() {
        Ok(client) => client,
        Err(err) => {
            ctx.finish_error(
                strip_system(&input),
                format!("Could not create HTTP client: {err}"),
            )
            .await;
            return;
        }
    };

    let setup_started = std::time::Instant::now();
    let workspace = match Workspace::new(&config.workspace) {
        Ok(workspace) => workspace,
        Err(message) => {
            ctx.finish_error(strip_system(&input), message).await;
            return;
        }
    };
    let instructions_started = std::time::Instant::now();
    let mut instructions = WorkspaceInstructions::load(workspace.root());
    let instructions_ms = instructions_started.elapsed().as_millis();
    let tools_started = std::time::Instant::now();
    let mut tools = workspace_tools(&ctx, &config, &cancel).await;
    let tools_ms = tools_started.elapsed().as_millis();
    // Discovery warnings used to sit in the system prompt, which made a
    // temporary server failure rewrite the cached prefix. They are user-facing
    // notices now; the model gets an unknown-tool result if it tries one.
    for warning in tools.warnings() {
        ctx.record_notice(Tone::Muted, warning.clone());
    }
    if cancel.is_cancelled() {
        crate::tools::shutdown_workspace(workspace.root());
        ctx.finish_stopped(strip_system(&input)).await;
        return;
    }
    let mut tool_context = ToolContext {
        workspace,
        cancel: cancel.clone(),
        access: ctx.access().clone(),
        planning: ctx.planning_scope().cloned(),
        plan_validation: Some(ctx.plan_validation_slot()),
        plan_details: Some(ctx.plan_details_slot()),
        jobs: ctx.jobs(),
        session_id: ctx.session_id().to_string(),
        window: ctx.window_label().to_string(),
        spill_root: ctx.state().spill_root.clone(),
    };

    let sources_started = std::time::Instant::now();
    let mut model_sources = load_model_sources(&config.workspace).await;
    let sources_ms = sources_started.elapsed().as_millis();

    let repo = crate::economizer::repo::repo_key(tool_context.workspace.root());
    // Worktree runs share the session's original project key; the checkout
    // path is not what the session history or successful-run envelope uses.
    let session_workspace = ctx
        .store()
        .session_meta(ctx.session_id())
        .ok()
        .flatten()
        .map(|meta| meta.workspace)
        .unwrap_or_else(|| config.workspace.clone());
    let prefix_started = std::time::Instant::now();
    let frozen = match prefix::prepare(
        &ctx.store(),
        ctx.session_id(),
        &config.model,
        &session_workspace,
        &repo,
        &mut tools,
        config.economizer.micro_skills,
        config.economizer.tool_prune != crate::ToolPruneMode::Off,
    ) {
        Ok(prefix) => Some(prefix),
        Err(error) => {
            crate::shared::log::key(format_args!(
                "[oaklet] economizer prefix unavailable: {error}"
            ));
            None
        }
    };
    let facts = frozen
        .as_ref()
        .map(|prefix| prefix.facts.clone())
        .unwrap_or_default();
    let prefix_ms = prefix_started.elapsed().as_millis();

    let prompt_started = std::time::Instant::now();
    let mut prompt = system_prompt(
        &config,
        &tools,
        &model_sources,
        instructions.render().as_deref(),
    );
    if !facts.is_empty() {
        prompt.append(&facts);
    }
    if frozen.is_some() {
        let _ = prefix::observe(
            &ctx.store(),
            ctx.session_id(),
            &config.model,
            &tools,
            &prompt.render(),
        );
    }
    let prompt_ms = prompt_started.elapsed().as_millis();
    crate::shared::log::key(format_args!(
        "[oaklet] run setup {} ms (instructions {instructions_ms} ms, tools {tools_ms} ms, prefix {prefix_ms} ms, model sources {sources_ms} ms, prompt {prompt_ms} ms)",
        setup_started.elapsed().as_millis()
    ));
    let mut messages = initial_messages(&prompt, input);
    let mut meter = Meter::default();
    let envelope = config
        .economizer
        .loop_guard
        .then(|| {
            ctx.store()
                .successful_step_p90(&session_workspace)
                .ok()
                .flatten()
        })
        .flatten();
    let mut guard = if config.economizer.loop_guard {
        TurnGuard::new(envelope)
    } else {
        TurnGuard::disabled()
    };
    let mut mode = tools.access().mode();
    // A forced compaction already shrank the prompt for the retry, so do not
    // immediately run the normal preflight on it again.
    let mut retry_directly = false;
    // Only one forced retry per step; a second rejection reports the error.
    let mut overflow_retried = false;

    loop {
        if cancel.is_cancelled() {
            ctx.finish_stopped(tail(&messages)).await;
            return;
        }

        // A background job that settled while this run was busy joins the
        // conversation at the next step, so the model can act on it without a
        // second run.
        for notice in ctx.take_notices() {
            let message = ctx.record_message(notice.message, Some(json!({ "hidden": true })));
            messages.push(message);
        }

        // A message the user sent while this turn was working joins here, after
        // every tool result and after any job notice. The model sees it first on
        // the next request, and the turn keeps its original access.
        for input in ctx.take_steer_inputs() {
            let mut display = input.display;
            if let Some(object) = display.as_object_mut() {
                object.insert("steer".into(), json!(true));
                object.insert("runId".into(), json!(ctx.run_id()));
            }
            let message = ctx.record_message(input.message, Some(display));
            messages.push(message);
        }
        let card_steers = match ctx.card_steers() {
            Ok(steers) => steers,
            Err(error) => {
                finish(&ctx, &cancel, &messages, error).await;
                return;
            }
        };
        let restored_after_retry =
            crate::chat::include_card_steers(&mut messages, &card_steers) && retry_directly;

        // This also runs before the first request of a run, so a saved history
        // that no longer fits the configured window after a model switch is
        // compacted before it is sent.
        if !retry_directly
            && let Err(err) = window::make_room(
                &client,
                &config,
                &mut tools,
                &mut messages,
                &mut meter,
                &mut prompt,
                &cancel,
                &ctx,
            )
            .await
        {
            finish(&ctx, &cancel, &messages, err).await;
            return;
        }
        retry_directly = false;
        let restored_after_compaction = crate::chat::include_card_steers(&mut messages, &card_steers);
        if (restored_after_retry || restored_after_compaction)
            && crate::shared::context::request_tokens(&messages, &tools.schemas())
                > crate::shared::context::input_limit(config.context_window)
        {
            finish(
                &ctx,
                &cancel,
                &messages,
                "The card's accepted steer messages do not fit with the remaining context. Increase the context window before continuing.",
            )
            .await;
            return;
        }
        if frozen.is_some() {
            let _ = prefix::observe(
                &ctx.store(),
                ctx.session_id(),
                &config.model,
                &tools,
                &prompt.render(),
            );
        }

        meter.set_schema_tokens(crate::shared::context::estimate_text(
            &tools.schemas().to_string(),
        ));
        let _ = meter.prepare(&messages);

        let reply = match step::request(
            &client,
            &config,
            &mut tools,
            &mut messages,
            &mut prompt,
            &cancel,
            &ctx,
            &mut overflow_retried,
        )
        .await
        {
            Ok(step::Next::Reply(reply)) => {
                ctx.presented_card_steers(&card_steers);
                ctx.record_usage(reply.usage);
                if let Some(usage) = reply.usage {
                    meter.record_prompt_tokens(usage.prompt_tokens);
                    // The gauge shows the provider's count, never a local guess.
                    ctx.context(context_usage(
                        &messages,
                        &tools,
                        &prompt,
                        usage.prompt_tokens,
                        config.context_window,
                    ));
                }
                reply
            }
            Ok(step::Next::Retry) => {
                // The retry is a different, smaller request. Price it before
                // the next usage anchor is recorded.
                meter.invalidate();
                let _ = meter.prepare(&messages);
                retry_directly = true;
                continue;
            }
            Err(err) => {
                finish(&ctx, &cancel, &messages, err).await;
                return;
            }
        };

        if reply.content.trim().is_empty() && reply.calls.is_empty() {
            finish(
                &ctx,
                &cancel,
                &messages,
                "The model returned an empty response.",
            )
            .await;
            return;
        }

        let assistant = assistant_message(&reply.content, &reply.reasoning, &reply.calls);
        let assistant = ctx.record_message(assistant, Some(json!({ "runId": ctx.run_id() })));
        messages.push(assistant);
        ctx.context(context_usage(
            &messages,
            &tools,
            &prompt,
            meter.pressure(&messages),
            config.context_window,
        ));
        if reply.calls.is_empty() {
            // A steer that arrived while this reply was streaming still gets a
            // step, so the message is never stranded behind a finished turn.
            if ctx.has_pending_steer() {
                continue;
            }
            match ctx.card_steers() {
                Ok(latest) if latest.len() > card_steers.len() => continue,
                Ok(_) => {}
                Err(error) => {
                    finish(&ctx, &cancel, &messages, error).await;
                    return;
                }
            }
            // The system prompt is rebuilt every turn; keep it out of the
            // conversation that is saved.
            ctx.finish_done(tail(&messages)).await;
            return;
        }

        guard.begin_step();
        let previous_directory = config.workspace.clone();
        let batch = tool_calls::run(
            &reply.calls,
            &mut tools,
            &mut tool_context,
            &ctx,
            &mut config,
            &mut guard,
            &mut messages,
        )
        .await;
        if batch.cancelled {
            ctx.finish_stopped(tail(&messages)).await;
            return;
        }
        // Entering or leaving a worktree rebuilds the registry. Reapply the
        // session snapshot so the visible tool set does not change mid-session.
        if let Some(prefix) = &frozen {
            tools.set_pruned(prefix.pruned.clone());
        }

        // Newly reached directories join the existing system prompt instead of
        // becoming a history message, so a later run starts from disk again
        // rather than replaying stale instructions.
        let moved = config.workspace != previous_directory;
        if moved {
            instructions = WorkspaceInstructions::load(tool_context.workspace.root());
            model_sources = load_model_sources(&config.workspace).await;
        }
        if reload_instructions(&mut instructions, &tool_context, &batch.instruction_touches)
            || tools.access().mode() != mode
            || moved
        {
            mode = tools.access().mode();
            prompt = system_prompt(
                &config,
                &tools,
                &model_sources,
                instructions.render().as_deref(),
            );
            if !facts.is_empty() {
                prompt.append(&facts);
            }
            if frozen.is_some() {
                let _ = prefix::observe(
                    &ctx.store(),
                    ctx.session_id(),
                    &config.model,
                    &tools,
                    &prompt.render(),
                );
            }
            messages[0] = json!({
                "role": "system",
                "content": prompt.render(),
            });
        }

        // A tool result cannot carry an image part on every OpenAI-compatible
        // provider. Attach the batch's images as one user turn after all tool
        // results, so the conversation stays valid and the model can see them.
        if !batch.images.is_empty() {
            let images = image_message(&batch.images);
            messages.push(ctx.record_hidden(crate::shared::context::source(images, "tool_images")));
        }

        // Reminders wait until every result in this batch exists, so a user
        // message never splits the tool results answering one assistant turn.
        for reminder in batch.reminders {
            let message = json!({ "role": "user", "content": reminder });
            messages.push(ctx.record_hidden(crate::shared::context::source(message, "reminder")));
        }
    }
}

async fn workspace_tools(ctx: &RunContext, config: &AppConfig, cancel: &Cancel) -> ToolRegistry {
    let mut tools = ToolRegistry::with_host_tools(ctx.app(), config, cancel).await;
    tools.set_access(ctx.access().clone());
    tools.set_planning_scope(ctx.planning_scope().cloned());
    tools.set_approved_plan(ctx.confirmed_plan());
    // Worktrees need the desktop app state to generate names and emit change
    // events; a headless TUI leaves the two tools out.
    if ctx.task_id().is_none()
        && let Some(app) = ctx.app()
    {
        for exiting in [false, true] {
            tools.push(Box::new(crate::tools::worktree::WorktreeTool {
                store: ctx.store(),
                app: app.clone(),
                exiting,
            }));
        }
    }
    if let (Some(task_id), Some(step)) = (ctx.task_id(), ctx.task_step()) {
        tools.push(Box::new(crate::tools::task::TaskStepTool {
            store: ctx.store(),
            run: Some(ctx.clone()),
            task_id: task_id.to_string(),
            step,
            app: ctx.app().cloned(),
            window: ctx.window_label().to_string(),
        }));
    }
    ensure_history_tool(&mut tools, ctx).await;
    tools
}

async fn load_model_sources(workspace: &str) -> Vec<String> {
    let workspace = workspace.to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        crate::workspace::architecture::prompt_model_sources(Path::new(&workspace))
    })
    .await
    .unwrap_or_default()
}

/// History without the system prompt, which is rebuilt for every request.
fn tail(messages: &[Value]) -> Vec<Value> {
    messages[1..].to_vec()
}

/// End the run with `error`, or as stopped when the user cancelled.
async fn finish(ctx: &RunContext, cancel: &Cancel, messages: &[Value], error: impl Into<String>) {
    let history = tail(messages);
    if cancel.is_cancelled() {
        ctx.finish_stopped(history).await;
    } else {
        ctx.finish_error(history, error).await;
    }
}

/// Load instructions from newly touched directories into the system prompt.
fn reload_instructions(
    instructions: &mut WorkspaceInstructions,
    tool_context: &ToolContext,
    touches: &[PathBuf],
) -> bool {
    let root = tool_context.workspace.root();
    let mut loaded = false;
    for path in touches {
        loaded |= instructions.touch(root, path);
    }
    loaded
}

/// Add `history_read` only once this chat has archived originals to read.
async fn ensure_history_tool(tools: &mut ToolRegistry, ctx: &RunContext) {
    if tools.get("history_read").is_some() {
        return;
    }
    let tool = crate::tools::history::HistoryRead::new(
        ctx.store(),
        ctx.session_id().to_string(),
        ctx.archived(),
    );
    if let Ok(Some(tool)) =
        tauri::async_runtime::spawn_blocking(move || tool.has_entries().then_some(tool)).await
    {
        tools.push(Box::new(tool));
    }
}

pub(crate) fn context_usage(
    messages: &[Value],
    tools: &ToolRegistry,
    prompt: &SystemPrompt,
    used: usize,
    window: usize,
) -> crate::store::ContextUsage {
    crate::store::ContextUsage::measured(
        used,
        window,
        crate::shared::context::breakdown(messages, &tools.schemas(), prompt.sections()),
    )
}

fn parse_args(raw: &str) -> Result<Value, String> {
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    let value: Value =
        serde_json::from_str(raw).map_err(|err| format!("Invalid tool arguments: {err}"))?;
    if !value.is_object() {
        return Err("Tool arguments must be a JSON object.".into());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_empty_and_invalid_arguments() {
        assert_eq!(parse_args("").unwrap(), json!({}));
        assert!(parse_args("not json").is_err());
        assert!(parse_args("[1,2]").is_err());
    }
}
