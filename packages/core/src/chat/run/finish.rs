//! Settle interrupted work, save the turn and publish its terminal state.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde::Serialize;
use serde_json::{Value, json};

use super::{
    PreparedRun, RunContext, RunInput, RunTrigger, prepare_run, trim_incomplete_tool_block,
};
use crate::chat::transcript::{settle_streaming, settle_unfinished_tools};
use crate::chat::{SessionView, Tone, notices::resume_notices};
use crate::store::{self, EventPayload, RunEnd};
use crate::tools::CancelHandle;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DoneEvent {
    session_id: String,
    run_id: String,
    session: Option<SessionView>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ErrorEvent {
    session_id: String,
    run_id: String,
    message: String,
    session: Option<SessionView>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoppedEvent {
    session_id: String,
    run_id: String,
    session: Option<SessionView>,
}

/// Give every unanswered assistant tool call a synthetic error result in the
/// run's pending events, preserving call order and existing started markers.
fn close_incomplete_tool_calls(pending: &mut Vec<EventPayload>, run_id: &str) {
    // Existing tool messages are created by `tool_start` and updated in place
    // by `tool_result`; remember whether each call has an outcome.
    let mut tool_message: HashMap<String, (usize, bool)> = HashMap::new();
    for (index, payload) in pending.iter().enumerate() {
        let EventPayload::Message { message, display } = payload else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let Some(id) = message.get("tool_call_id").and_then(Value::as_str) else {
            continue;
        };
        let waiting = display
            .as_ref()
            .and_then(|display| display.get("pending"))
            .and_then(Value::as_bool)
            == Some(true);
        tool_message.insert(id.to_string(), (index, waiting));
    }

    let mut missing: Vec<(String, String)> = Vec::new();
    for payload in pending.iter() {
        let EventPayload::Message { message, .. } = payload else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(calls) = message.get("tool_calls").and_then(Value::as_array) else {
            continue;
        };
        for call in calls {
            let Some(id) = call.get("id").and_then(Value::as_str) else {
                continue;
            };
            if tool_message.get(id).is_some_and(|(_, waiting)| !*waiting) {
                continue;
            }
            let name = call
                .pointer("/function/name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            missing.push((id.to_string(), name));
        }
    }

    for (id, name) in missing {
        let started = tool_message.get(&id).map(|(index, _)| *index);
        let text = if started.is_some() {
            "The tool call was interrupted after it started, but no result was recorded. \
             Its outcome is unknown; verify external state before retrying."
        } else {
            "The tool call was interrupted before it started. Retry it if it is still needed."
        };
        if let Some(index) = started {
            if let EventPayload::Message { message, display } = &mut pending[index] {
                message["content"] = json!(text);
                if let Some(display) = display.as_mut().and_then(Value::as_object_mut) {
                    display.insert("ok".into(), json!(false));
                    display.remove("pending");
                }
            }
        } else {
            pending.push(EventPayload::Message {
                message: json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": text,
                }),
                display: Some(json!({
                    "runId": run_id,
                    "name": name,
                    "ok": false,
                    "hidden": true,
                })),
            });
        }
    }
}

impl RunContext {
    /// Give every unanswered assistant tool call a durable error result.
    ///
    /// A stop or provider failure can land between the assistant message and
    /// its tool results. Persisting that gap would make the next request
    /// invalid, so close it here while the run still owns its event buffer.
    fn repair_incomplete_tool_calls(&self) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        close_incomplete_tool_calls(&mut pending, &self.run_id);
    }

    pub async fn finish_done(&self, messages: Vec<Value>) {
        self.finish(messages, "done", None).await;
    }

    pub async fn finish_error(&self, messages: Vec<Value>, message: impl Into<String>) {
        self.finish(messages, "error", Some(message.into())).await;
    }

    pub async fn finish_stopped(&self, messages: Vec<Value>) {
        self.finish(messages, "stopped", None).await;
    }

    /// Persist the whole turn, release the live handle, then publish the final
    /// view. If the write fails the run still ends, and the in-memory view is
    /// sent so the client keeps what it saw.
    async fn finish(&self, mut messages: Vec<Value>, status: &'static str, error: Option<String>) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        self.close_card_input();
        if status == "done" {
            self.record_plan();
        }

        // A stopped or failed stream never reaches the assistant-message
        // handoff. Persist what the user already saw instead of letting the
        // database-backed final view erase the partial answer.
        let mut partial = std::mem::take(
            &mut *self
                .partial
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        if status != "done" && (!partial.content.is_empty() || !partial.reasoning.is_empty()) {
            partial.settle_reasoning(store::now_ms() as u64);
            let mut display = json!({ "runId": self.run_id, "interrupted": true });
            if let Some(duration) = partial.reasoning_duration_ms {
                display["reasoningDurationMs"] = json!(duration);
            }
            let mut message = json!({ "role": "assistant", "content": partial.content });
            if !partial.reasoning.is_empty() {
                message["reasoning_content"] = json!(partial.reasoning);
            }
            messages.push(self.record_message(message, Some(display)));
        }

        let messages = trim_incomplete_tool_block(messages);

        let context = {
            let mut view = self
                .view
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            self.repair_incomplete_tool_calls();
            settle_streaming(&mut view.items);
            settle_unfinished_tools(&mut view.items);
            match status {
                "error" => {
                    let text = error.clone().unwrap_or_else(|| "The run failed.".into());
                    self.record_notice(Tone::Error, text.clone());
                    view.items
                        .push(json!({ "kind": "notice", "tone": Tone::Error, "text": text }));
                }
                "stopped" => {
                    self.record_notice(Tone::Muted, "Stopped.");
                    view.items
                        .push(json!({ "kind": "notice", "tone": Tone::Muted, "text": "Stopped." }));
                }
                _ => {}
            }
            view.context.clone()
        };

        let sizes = *self
            .compaction_sizes
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let compaction = self
            .compacted
            .load(Ordering::SeqCst)
            .then(|| store::CompactionEnd {
                surface: messages.clone(),
                before: sizes.map(|(before, _)| before).unwrap_or(0),
                after: sizes.map(|(_, after)| after).unwrap_or(0),
            });
        let end = Arc::new(RunEnd {
            session_id: self.session_id.clone(),
            run_id: self.run_id.clone(),
            start_seq: self.start_seq,
            status,
            finished_at: store::now_ms(),
            appended: std::mem::take(
                &mut *self
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ),
            compaction,
            context,
            usage: self.usage(),
            error: error.clone(),
        });
        let store = self.state.chat.store.clone();
        let saving = end.clone();
        #[cfg(test)]
        let finish_gate = self.finish_gate.clone();
        let saved = tauri::async_runtime::spawn_blocking(move || {
            let saved = store.finish_run(&saving);
            #[cfg(test)]
            if let Some(gate) = finish_gate {
                gate.pass();
            }
            saved
        })
        .await;

        // Keep the live view marked running until the write completes: pollers
        // treat `running == false` as proof the transcript is durable and may
        // immediately begin another run on a second connection.
        let final_view = {
            let mut view = self
                .view
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            view.running = false;
            view.active_run_id = None;
            view.blocked = false;
            view.clone()
        };

        let (session, save_error) = match saved {
            Ok(Ok(session)) => (Some(self.state.chat.view(session)), None),
            Ok(Err(error)) => (None, Some(error)),
            Err(error) => (None, Some(format!("Could not save the session: {error}"))),
        };
        if let Some(task_id) = self.task_id.as_deref() {
            self.settle_task(task_id, status, error.as_deref(), save_error.as_deref())
                .await;
        }
        let mut session = session.unwrap_or(final_view);
        if let Some(save_error) = &save_error {
            session.items.push(json!({
                "kind": "notice",
                "tone": Tone::Error,
                "text": format!(
                    "The reply could not be saved: {save_error}"
                ),
            }));
        }

        let discard_pending = {
            let mut live = self.state.chat.live();
            let run = live.runs.remove(&self.run_id);
            if self.task_id.is_some() {
                live.notices.remove(&self.session_id);
            }
            let send_pending = run.is_some_and(|run| run.send_pending_on_stop)
                && !live.closing.contains(&self.window_label);
            let discard_pending = !send_pending
                && (status == "stopped"
                    || (save_error.is_none() && status == "error" && self.auto_resume));
            if save_error.is_some() {
                live.unsaved
                    .insert(self.run_id.clone(), (self.window_label.clone(), end));
            }
            if discard_pending {
                live.clear_pending(&self.session_id);
            }
            live.sync_pending(&mut session);
            discard_pending
        };

        let mut followup = None;
        if self.task_id.is_none()
            && save_error.is_none()
            && !discard_pending
            && !session.pending.is_empty()
        {
            match self.prepare_resume(&session.workspace) {
                Ok(run) => followup = run,
                Err(error) => {
                    crate::shared::log::key(format_args!(
                        "[oaklet] queued message not delivered: {error}"
                    ));
                    session.items.push(json!({
                        "kind": "notice",
                        "tone": Tone::Error,
                        "text": format!("Queued message is still pending: {error}"),
                    }));
                }
            }
        }
        if let Some(run) = &followup {
            let next = run.ctx.view.lock().unwrap_or_else(|p| p.into_inner());
            // Keep the full settled reply, even if it exceeds one transcript page.
            session.items.extend(
                next.items
                    .iter()
                    .filter(|item| {
                        item.get("seq").and_then(Value::as_i64) == Some(run.ctx.start_seq)
                    })
                    .cloned(),
            );
            session.pending.clone_from(&next.pending);
            session.pending_revision = next.pending_revision;
            session.active_run_id.clone_from(&next.active_run_id);
            session.turns = next.turns;
            session.updated_at = next.updated_at;
            session.running = true;
        }

        if let Some(save_error) = &save_error {
            crate::shared::log::key(format_args!("[oaklet] {save_error}"));
        }

        match status {
            "done" => {
                if let Some(save_error) = &save_error {
                    self.emit(
                        "agent:error",
                        ErrorEvent {
                            session_id: self.session_id.clone(),
                            run_id: self.run_id.clone(),
                            message: format!(
                                "The reply finished but could not be saved: {save_error}"
                            ),
                            session: Some(session),
                        },
                    );
                } else {
                    self.emit(
                        "agent:done",
                        DoneEvent {
                            session_id: self.session_id.clone(),
                            run_id: self.run_id.clone(),
                            session: Some(session),
                        },
                    );
                }
            }
            "error" => self.emit(
                "agent:error",
                ErrorEvent {
                    session_id: self.session_id.clone(),
                    run_id: self.run_id.clone(),
                    message: error.unwrap_or_else(|| "The run failed.".into()),
                    session: Some(session),
                },
            ),
            _ => self.emit(
                "agent:stopped",
                StoppedEvent {
                    session_id: self.session_id.clone(),
                    run_id: self.run_id.clone(),
                    session: Some(session),
                },
            ),
        }

        // Publish the committed user message before the new run can stream.
        if let Some(run) = followup {
            if let Some(app) = &self.app {
                run.spawn(app.clone());
            }
        } else if self.task_id.is_none()
            && save_error.is_none()
            && status != "stopped"
            && self.state.chat.pending_views(&self.session_id).is_empty()
        {
            resume_notices(self);
        }
    }

    /// Open one more turn for a message left after this run.
    fn prepare_resume(&self, workspace: &str) -> Result<Option<PreparedRun>, String> {
        let mut config = self
            .state
            .config
            .lock()
            .map_err(|_| "Agent state is unavailable.".to_string())?
            .clone();
        config.workspace = self
            .store()
            .worktree_directory(&self.session_id, workspace)?;
        let (cancel_handle, cancel) = CancelHandle::new();
        prepare_run(
            self.state(),
            self.window_label(),
            &self.session_id,
            RunTrigger::User,
            config,
            RunInput::Queued,
            cancel,
            cancel_handle,
            None,
            None,
            None,
        )
    }

    /// Persist a pending plan when this turn ended in planning rather than edits.
    fn record_plan(&self) {
        if !self.records_plan {
            return;
        }
        let Some(assessment) = self.access().assessment() else {
            return;
        };
        if !assessment.needs_plan() {
            return;
        }
        let steps = self.last_assistant_text();
        let mut validation = self
            .plan_validation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .or_else(|| {
                (self.plan_requires_validation
                    || assessment.impact != crate::tools::ArchitectureImpact::None)
                    .then(|| store::PlanValidation {
                        error: Some(
                            "Validate the architecture diff before implementing this plan.".into(),
                        ),
                        ..Default::default()
                    })
            });
        if self.access().plan_baseline_stale() {
            let validation = validation.get_or_insert_with(store::PlanValidation::default);
            validation.status = store::PlanValidationStatus::Invalid;
            validation.valid = false;
            validation.error = Some(crate::tools::PLAN_BASELINE_CHANGED.into());
        }
        let details = self
            .plan_details
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .map(Box::new);
        self.record(EventPayload::Plan {
            version: self.next_plan_version(),
            status: store::PlanStatus::Pending,
            steps,
            details,
            validation: validation.map(Box::new),
        });
    }

    /// Move the queue task to its end state after the run finished.
    ///
    /// Settlement runs even when the transcript could not be saved, so a
    /// storage failure never leaves the task and its board stuck on running.
    async fn settle_task(
        &self,
        task_id: &str,
        status: &'static str,
        error: Option<&str>,
        save_error: Option<&str>,
    ) {
        let store = self.state.chat.store.clone();
        let id = task_id.to_owned();
        let run_error = error.map(str::to_owned);
        let save_error = save_error.map(str::to_owned);
        let step = self.task_step();
        let status = if self
            .state
            .chat
            .live()
            .runs
            .get(&self.run_id)
            .is_some_and(|run| run.cancel.is_cancelled())
        {
            "stopped"
        } else {
            status
        };
        let settled = tauri::async_runtime::spawn_blocking(move || {
            settle_card_run(
                &store,
                &id,
                step,
                status,
                run_error.as_deref(),
                save_error.as_deref(),
            )
        })
        .await;
        match settled {
            Ok(Ok(settlement)) => {
                if let Some(app) = &self.app {
                    if settlement.changed {
                        crate::tasks::emit_changed(app, &self.window_label, task_id);
                    }
                    if let Some((next, attempt)) = settlement.next {
                        let app = app.clone();
                        let state = self.state.clone();
                        let window = self.window_label.clone();
                        let task_id = task_id.to_owned();
                        tauri::async_runtime::spawn(async move {
                            if let Err(error) = crate::tasks::advance_card(
                                &app, &state, &window, &task_id, next, attempt,
                            )
                            .await
                            {
                                crate::shared::log::key(format_args!(
                                    "[oaklet] could not advance task {task_id}: {error}"
                                ));
                            }
                        });
                    }
                }
            }
            Ok(Err(error)) => crate::shared::log::key(format_args!(
                "[oaklet] could not settle task {task_id}: {error}"
            )),
            Err(error) => crate::shared::log::key(format_args!(
                "[oaklet] could not settle task {task_id}: {error}"
            )),
        }
    }

    /// The final assistant reply becomes the card's implementation steps.
    fn last_assistant_text(&self) -> String {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending
            .iter()
            .rev()
            .find_map(|payload| match payload {
                EventPayload::Message { message, display }
                    if message.get("role").and_then(Value::as_str) == Some("assistant")
                        && !display
                            .as_ref()
                            .and_then(|display| display.get("hidden"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false) =>
                {
                    message_text(message.get("content"))
                }
                _ => None,
            })
            .unwrap_or_default()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct CardSettlement {
    changed: bool,
    next: Option<(u64, u32)>,
}

/// Settle one card from the terminal state of its run.
///
/// A done card with later work leaves the task running and returns the next
/// card for the caller to start. Every failure pauses the task and keeps the
/// worktree; a done card's summary and commit are never rolled back.
fn settle_card_run(
    store: &crate::store::Store,
    task_id: &str,
    step: Option<u64>,
    run_status: &str,
    run_error: Option<&str>,
    save_error: Option<&str>,
) -> Result<CardSettlement, String> {
    let Some(task) = store.task_by_id(task_id)? else {
        return Ok(CardSettlement::default());
    };
    if task.status != store::TaskStatus::Running {
        return Ok(CardSettlement::default());
    }
    let now = store::now_ms();
    let Some(number) = step else {
        store.settle_task(
            task_id,
            store::TaskStatus::Paused,
            Some("This run did not record which card it was executing. Continue the task from the Queue."),
            now,
        )?;
        return Ok(CardSettlement {
            changed: true,
            next: None,
        });
    };
    let Some(card) = task.steps.iter().find(|card| card.number == number) else {
        store.settle_task(
            task_id,
            store::TaskStatus::Paused,
            Some("The running card is no longer part of this task."),
            now,
        )?;
        return Ok(CardSettlement {
            changed: true,
            next: None,
        });
    };
    let message = if let Some(save_error) = save_error {
        format!("The reply could not be saved: {save_error}")
    } else if run_status == "stopped" {
        "Stopped.".into()
    } else if run_status == "error" {
        run_error.unwrap_or("The run failed.").to_string()
    } else {
        "The run ended before the current task card was completed.".into()
    };
    if save_error.is_none() && run_status == "done" && card.status == store::TaskStepStatus::Done {
        if let Err(error) = crate::tasks::check_card_boundary(task.worktree_path.as_deref()) {
            store.settle_task(task_id, store::TaskStatus::Paused, Some(&error), now)?;
            return Ok(CardSettlement {
                changed: true,
                next: None,
            });
        }
        if store.all_steps_done(task_id)? {
            store.settle_task(task_id, store::TaskStatus::Done, None, now)?;
            return Ok(CardSettlement {
                changed: true,
                next: None,
            });
        }
        let next = crate::tasks::first_unfinished(&task).map(|card| (card.number, card.attempt));
        return match next {
            Some(next) => Ok(CardSettlement {
                changed: true,
                next: Some(next),
            }),
            None => {
                store.settle_task(
                    task_id,
                    store::TaskStatus::Paused,
                    Some("The task plan is inconsistent: no unfinished card was found."),
                    now,
                )?;
                Ok(CardSettlement {
                    changed: true,
                    next: None,
                })
            }
        };
    }
    if card.status != store::TaskStepStatus::Done && card.status != store::TaskStepStatus::Failed {
        store.fail_task_step(task_id, number, Some(&message), now)?;
    }
    store.settle_task(task_id, store::TaskStatus::Paused, Some(&message), now)?;
    Ok(CardSettlement {
        changed: true,
        next: None,
    })
}

fn message_text(content: Option<&Value>) -> Option<String> {
    match content {
        Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
        Some(Value::Array(parts)) => {
            let text = parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            (!text.trim().is_empty()).then_some(text)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
