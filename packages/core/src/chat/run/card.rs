use std::collections::HashSet;
use std::sync::atomic::Ordering;

use serde_json::Value;

use super::{RunContext, RunTrigger};
use crate::shared::context::{MessageId, message_id};
use crate::store::{SessionKind, Store, TaskStatus, TaskStepStatus};

pub(super) fn guard_run(
    store: &Store,
    session: &str,
    trigger: RunTrigger,
    task_id: Option<&str>,
    step: Option<u64>,
) -> Result<(), String> {
    if store.session_kind(session)? != Some(SessionKind::TaskCard) {
        return if trigger == RunTrigger::Task {
            Err("A task run requires a card session.".into())
        } else {
            Ok(())
        };
    }
    if trigger == RunTrigger::Task
        && store.task_card_session(session)?.is_some_and(|task| {
            Some(task.id.as_str()) == task_id
                && task.status == TaskStatus::Running
                && task.steps.iter().any(|card| {
                    Some(card.number) == step
                        && card.session_id.as_deref() == Some(session)
                        && card.status == TaskStepStatus::Running
                })
        })
    {
        return Ok(());
    }
    Err(crate::tasks::CARD_FINISHED.into())
}

impl RunContext {
    pub(crate) fn card_steers(&self) -> Result<Vec<(i64, Value)>, String> {
        if self.task_id.is_some() {
            self.store().card_steers(&self.session_id)
        } else {
            Ok(Vec::new())
        }
    }

    pub(crate) fn presented_card_steers(&self, steers: &[(i64, Value)]) {
        if let Some((last, _)) = steers.last()
            && let Some(input) = self
                .state
                .chat
                .live()
                .runs
                .get_mut(&self.run_id)
                .and_then(|run| run.card_input.as_mut())
        {
            input.presented_through = *last;
        }
    }

    pub(crate) fn begin_card_commit(
        &self,
        reported: &HashSet<i64>,
        cancel: &crate::tools::Cancel,
    ) -> Result<(), String> {
        let mut live = self.state.chat.live();
        if cancel.is_cancelled() {
            return Err("Stopped.".into());
        }
        let input = live
            .runs
            .get_mut(&self.run_id)
            .and_then(|run| run.card_input.as_mut())
            .filter(|_| !self.finished.load(Ordering::SeqCst))
            .ok_or(crate::tasks::CARD_FINISHED)?;
        let steers = self.card_steers()?;
        if steers
            .last()
            .is_some_and(|(seq, _)| *seq > input.presented_through)
        {
            return Err("A new steer arrived. Read it, handle and verify it, then call task_step(done) again.".into());
        }
        if reported.len() != steers.len() || steers.iter().any(|(seq, _)| !reported.contains(seq)) {
            return Err("Provide a steer_results entry with the handling and verification for every accepted Card steer before completing the card.".into());
        }
        input.open = false;
        Ok(())
    }

    pub(super) fn close_card_input(&self) {
        if self.task_id.is_some()
            && let Some(input) = self
                .state
                .chat
                .live()
                .runs
                .get_mut(&self.run_id)
                .and_then(|run| run.card_input.as_mut())
        {
            input.open = false;
        }
    }
}

/// Restore originals that compaction moved out of the next model request.
pub(crate) fn include_card_steers(messages: &mut Vec<Value>, steers: &[(i64, Value)]) -> bool {
    if steers.is_empty() {
        return false;
    }
    let ids: HashSet<_> = steers.iter().map(|(seq, _)| *seq).collect();
    let included: HashSet<_> = messages
        .iter()
        .filter_map(|message| match message_id(message) {
            Ok(MessageId::Stored(seq)) if ids.contains(&seq) => Some(seq),
            _ => None,
        })
        .collect();
    if included.len() == steers.len() {
        return false;
    }
    // When restoring a compacted steer, keep the order of the user's requirements.
    let restore_order = included.iter().max().is_some_and(|last| {
        steers
            .iter()
            .any(|(seq, _)| seq < last && !included.contains(seq))
    });
    if restore_order {
        messages.retain(|message| !matches!(message_id(message), Ok(MessageId::Stored(seq)) if ids.contains(&seq)));
    }
    messages.extend(
        steers
            .iter()
            .filter(|(seq, _)| restore_order || !included.contains(seq))
            .map(|(_, message)| message.clone()),
    );
    true
}
