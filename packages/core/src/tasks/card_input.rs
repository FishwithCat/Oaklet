//! Input rules that keep card sessions scoped to their live card run.

use crate::store::{SessionKind, Store, TaskStatus, TaskStepStatus};

use super::push::task_command_note;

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
    if task_command_note(text).is_some() {
        return Err("Card sessions cannot use /task.".into());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NewTask;

    use crate::tasks::test_support::two_card_plan;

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
        let error = guard_card_send(&store, "card", "/task", true).unwrap_err();
        assert!(error.contains("cannot use /task"), "{error}");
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
}
