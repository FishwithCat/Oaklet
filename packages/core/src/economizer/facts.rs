//! LLM-free micro-skills: learn a command form that worked in this repository
//! after another form of the same intent failed for an environment reason.
//!
//! Only the command forms, the intent, and the error class are stored. Tool
//! output never reaches the database.

use std::collections::BTreeMap;

use serde_json::Value;

use super::command::{command_form, error_class, is_environment_class, redact_env};
use crate::shared::context::estimate_text;
use crate::store::{Event, EventPayload, NewFact, RepoFact, Store, now_ms};
use crate::tools::ToolOutcome;

const SCAN_SESSIONS: usize = 30;
const MAX_FACTS: usize = 8;
const MAX_FACT_TOKENS: usize = 600;
const HEADER: &str = "Workspace facts learned from earlier sessions in this repository. They may be \
stale; verify before relying on them.";

#[derive(Clone, Debug)]
struct CommandRun {
    form: String,
    intent: &'static str,
    ok: bool,
    class: &'static str,
}

/// Scan recent sessions and update facts. The evidence primary key makes
/// repeated scans of the same session idempotent.
pub(crate) fn learn(store: &Store, workspace: &str, repo: &str) -> Result<usize, String> {
    let sessions = store.recent_session_events(workspace, SCAN_SESSIONS)?;
    let now = now_ms();
    let mut by_session: Vec<(String, i64, Vec<CommandRun>)> = Vec::with_capacity(sessions.len());
    for (session_id, updated_at, events) in sessions {
        by_session.push((session_id, updated_at, commands(&events)));
    }

    for (session_id, _, commands) in &by_session {
        for (index, failing) in commands.iter().enumerate() {
            if failing.ok || !is_environment_class(failing.class) {
                continue;
            }
            let Some(working) = commands[index + 1..]
                .iter()
                .find(|command| command.ok && command.intent == failing.intent)
            else {
                continue;
            };
            if working.form == failing.form {
                continue;
            }
            let fact = NewFact {
                workspace: repo,
                kind: "command_form",
                intent: failing.intent,
                working_form: &working.form,
                failing_form: &failing.form,
                error_class: failing.class,
            };
            store.record_fact_evidence(&fact, session_id, "confirm", now)?;
        }
    }

    // A working form that later fails the same way is a contradiction.
    let facts = store.repo_facts(repo)?;
    for fact in facts.iter().filter(|fact| fact.status == "active") {
        for (session_id, updated_at, commands) in &by_session {
            if *updated_at <= fact.created_at {
                continue;
            }
            let contradicted = commands.iter().any(|command| {
                command.intent == fact.intent
                    && command.form == fact.working_form
                    && !command.ok
                    && command.class == fact.error_class
            });
            if !contradicted {
                continue;
            }
            let update = NewFact {
                workspace: repo,
                kind: &fact.kind,
                intent: &fact.intent,
                working_form: &fact.working_form,
                failing_form: &fact.failing_form,
                error_class: &fact.error_class,
            };
            store.record_fact_evidence(&update, session_id, "contradiction", now)?;
        }
    }

    // Two consecutive sessions that use another form retire the fact.
    let facts = store.repo_facts(repo)?;
    for fact in facts.iter().filter(|fact| fact.status == "active") {
        let mut seen = 0;
        for (_, updated_at, commands) in &by_session {
            if *updated_at <= fact.updated_at {
                continue;
            }
            if !commands.iter().any(|command| command.intent == fact.intent) {
                continue;
            }
            seen += 1;
            if commands
                .iter()
                .any(|command| command.form == fact.working_form)
            {
                break;
            }
            if seen >= 2 {
                store.retire_fact(&fact.id, now)?;
                break;
            }
        }
    }

    Ok(active(store, repo)?.len())
}

/// Active, non-forgotten facts in the order they were last confirmed.
pub(crate) fn active(store: &Store, repo: &str) -> Result<Vec<RepoFact>, String> {
    let mut facts: Vec<RepoFact> = store
        .repo_facts(repo)?
        .into_iter()
        .filter(|fact| fact.status == "active" && !fact.forgotten)
        .collect();
    facts.sort_by_key(|fact| std::cmp::Reverse(fact.updated_at));
    Ok(facts)
}

/// Render facts for the system prompt, capped by count and token estimate.
pub(crate) fn render(facts: &[RepoFact]) -> String {
    let mut lines = Vec::new();
    let mut tokens = estimate_text(HEADER);
    for fact in facts.iter().take(MAX_FACTS) {
        let line = format!(
            "- {} command: `{}` failed with {}; `{}` worked.",
            fact.intent, fact.failing_form, fact.error_class, fact.working_form
        );
        let cost = estimate_text(&line);
        if tokens + cost > MAX_FACT_TOKENS {
            break;
        }
        tokens += cost;
        lines.push(line);
    }
    if lines.is_empty() {
        return String::new();
    }
    format!("{HEADER}\n{}", lines.join("\n"))
}

fn commands(events: &[Event]) -> Vec<CommandRun> {
    let mut calls: BTreeMap<String, (String, Value)> = BTreeMap::new();
    let mut commands = Vec::new();
    for event in events {
        let EventPayload::Message { message, display } = &event.payload else {
            continue;
        };
        match message.get("role").and_then(Value::as_str) {
            Some("assistant") => {
                let Some(list) = message.get("tool_calls").and_then(Value::as_array) else {
                    continue;
                };
                for call in list {
                    let Some(id) = call.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let name = call
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let args = call
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .and_then(|raw| serde_json::from_str(raw).ok())
                        .unwrap_or(Value::Null);
                    calls.insert(id.to_string(), (name, args));
                }
            }
            Some("tool") => {
                let Some(id) = message.get("tool_call_id").and_then(Value::as_str) else {
                    continue;
                };
                let Some((name, args)) = calls.get(id) else {
                    continue;
                };
                if name != "run_command" {
                    continue;
                }
                let form = redact_env(&command_form(args));
                let Some(intent) = super::command::intent(&form) else {
                    continue;
                };
                let ok = display
                    .as_ref()
                    .and_then(|display| display.get("ok"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let output = message
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let outcome = ToolOutcome {
                    ok,
                    output: output.to_string(),
                    images: Vec::new(),
                    diffs: Vec::new(),
                    outcome: None,
                };
                commands.push(CommandRun {
                    form,
                    intent,
                    ok,
                    class: error_class("run_command", &outcome),
                });
            }
            _ => {}
        }
    }
    commands
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::store::{EventPayload, NewUserTurn, RunEnd, Store};

    fn turn(text: &str) -> NewUserTurn {
        NewUserTurn {
            message: json!({ "role": "user", "content": text }),
            display: None,
            title: Some("test".into()),
        }
    }

    fn call(id: &str, command: &str) -> Value {
        json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [{
                "id": id,
                "type": "function",
                "function": {
                    "name": "run_command",
                    "arguments": json!({ "command": command }).to_string(),
                }
            }],
        })
    }

    fn result(id: &str, ok: bool, output: &str) -> EventPayload {
        EventPayload::Message {
            message: json!({ "role": "tool", "tool_call_id": id, "content": output }),
            display: Some(json!({ "name": "run_command", "ok": ok })),
        }
    }

    fn base() -> i64 {
        crate::store::now_ms()
    }

    fn session(store: &Store, id: &str, workspace: &str, now: i64, working: &str) {
        store.create_session(id, workspace, now).unwrap();
        let start = store
            .begin_run(id, &format!("r-{id}"), &turn("run tests"), now)
            .unwrap();
        let appended = vec![
            EventPayload::Message {
                message: call("a", "pytest"),
                display: None,
            },
            result("a", false, "pytest: command not found"),
            EventPayload::Message {
                message: call("b", working),
                display: None,
            },
            result("b", true, "all tests passed"),
            EventPayload::Message {
                message: json!({ "role": "assistant", "content": "done" }),
                display: None,
            },
        ];
        store
            .finish_run(&RunEnd {
                session_id: id.into(),
                run_id: format!("r-{id}"),
                start_seq: start.start_seq,
                status: "done",
                finished_at: now + 1,
                appended,
                compaction: None,
                context: None,
                usage: Default::default(),
                error: None,
            })
            .unwrap();
    }

    #[test]
    fn needs_three_distinct_sessions_before_a_fact_is_active() {
        let store = Store::in_memory().unwrap();
        session(&store, "s1", "/work/a", base(), "python -m pytest");
        session(&store, "s2", "/work/a", base() + 1, "python -m pytest");
        let count = learn(&store, "/work/a", "/repo").unwrap();
        assert_eq!(count, 0);
        assert!(render(&active(&store, "/repo").unwrap()).is_empty());

        session(&store, "s3", "/work/a", base() + 2, "python -m pytest");
        let count = learn(&store, "/work/a", "/repo").unwrap();
        assert_eq!(count, 1);
        let text = render(&active(&store, "/repo").unwrap());
        assert!(text.contains("python -m pytest"));
        assert!(text.contains("pytest"));
        assert!(text.contains("test"));
        assert!(text.contains("stale"));
    }

    #[test]
    fn a_single_observation_does_not_inject() {
        let store = Store::in_memory().unwrap();
        session(&store, "s1", "/work/a", base(), "python -m pytest");
        learn(&store, "/work/a", "/repo").unwrap();
        assert!(render(&active(&store, "/repo").unwrap()).is_empty());
    }

    #[test]
    fn a_failing_working_form_retires_the_fact() {
        let store = Store::in_memory().unwrap();
        for (index, id) in ["s1", "s2", "s3"].iter().enumerate() {
            session(
                &store,
                id,
                "/work/a",
                base() + index as i64,
                "python -m pytest",
            );
        }
        learn(&store, "/work/a", "/repo").unwrap();
        assert_eq!(active(&store, "/repo").unwrap().len(), 1);

        store.create_session("s4", "/work/a", 20).unwrap();
        let start = store.begin_run("s4", "r4", &turn("again"), 20).unwrap();
        store
            .finish_run(&RunEnd {
                session_id: "s4".into(),
                run_id: "r4".into(),
                start_seq: start.start_seq,
                status: "done",
                finished_at: base() + 11,
                appended: vec![
                    EventPayload::Message {
                        message: call("a", "python -m pytest"),
                        display: None,
                    },
                    result("a", false, "pytest: command not found"),
                ],
                compaction: None,
                context: None,
                usage: Default::default(),
                error: None,
            })
            .unwrap();
        learn(&store, "/work/a", "/repo").unwrap();
        assert!(active(&store, "/repo").unwrap().is_empty());
    }

    #[test]
    fn two_sessions_using_another_form_retire_the_fact() {
        let store = Store::in_memory().unwrap();
        for (index, id) in ["s1", "s2", "s3"].iter().enumerate() {
            session(
                &store,
                id,
                "/work/a",
                base() + index as i64,
                "python -m pytest",
            );
        }
        learn(&store, "/work/a", "/repo").unwrap();
        assert_eq!(active(&store, "/repo").unwrap().len(), 1);

        session(&store, "s4", "/work/a", base() + 10, "python -m unittest");
        learn(&store, "/work/a", "/repo").unwrap();
        assert_eq!(
            active(&store, "/repo").unwrap().len(),
            1,
            "one alternate session is not enough"
        );
        session(&store, "s5", "/work/a", base() + 11, "python -m unittest");
        learn(&store, "/work/a", "/repo").unwrap();
        assert!(active(&store, "/repo").unwrap().is_empty());
    }

    #[test]
    fn forgetting_a_fact_stops_injection_and_relearning() {
        let store = Store::in_memory().unwrap();
        for (index, id) in ["s1", "s2", "s3"].iter().enumerate() {
            session(
                &store,
                id,
                "/work/a",
                base() + index as i64,
                "python -m pytest",
            );
        }
        learn(&store, "/work/a", "/repo").unwrap();
        let facts = active(&store, "/repo").unwrap();
        assert_eq!(facts.len(), 1);
        store.forget_fact(&facts[0].id, 100).unwrap();
        assert!(active(&store, "/repo").unwrap().is_empty());
        session(&store, "s9", "/work/a", base() + 20, "python -m pytest");
        learn(&store, "/work/a", "/repo").unwrap();
        assert!(store.repo_facts("/repo").unwrap()[0].forgotten);
        assert!(active(&store, "/repo").unwrap().is_empty());
    }
}
