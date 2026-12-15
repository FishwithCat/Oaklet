//! Loop guard: the original repeated-call reminder plus a result-aware layer
//! that notices failure loops, dense errors, and runs far past the usual step
//! envelope.
//!
//! The guard never blocks a call and never stops a run. It appends model-facing
//! reminders, sends at most one redirect per turn, and, when a run is clearly
//! stuck, emits one user-visible notice.

use std::collections::VecDeque;

use serde_json::Value;

use super::command::{command_form, error_class, failure_signature};
use crate::tools::{ProcessOutcome, ToolOutcome};

/// Consecutive identical calls that earn a reminder.
const THRESHOLDS: [usize; 3] = [3, 5, 8];
/// Arguments shown in the detailed reminder; the full value is always compared.
const PREVIEW_CHARS: usize = 500;
/// Human-readable label; internal source metadata identifies injected messages.
pub(crate) const REMINDER_PREFIX: &str = "Oaklet loop guard: ";
/// How many recent attempts a redirect quotes.
const REDIRECT_ATTEMPTS: usize = 3;

/// Tracks one run's consecutive identical calls.
#[derive(Default)]
pub struct RepeatGuard {
    last: Option<(String, String)>,
    count: usize,
}

impl RepeatGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record one call and return a reminder when its count is a threshold.
    pub fn observe(&mut self, name: &str, args: &Value) -> Option<String> {
        let key = (name.to_string(), canonical(args));
        if self.last.as_ref() == Some(&key) {
            self.count += 1;
        } else {
            self.last = Some(key);
            self.count = 1;
        }

        if !THRESHOLDS.contains(&self.count) {
            return None;
        }

        let count = self.count;
        if count == THRESHOLDS[0] {
            return Some(format!(
                "{REMINDER_PREFIX}you have called `{name}` {count} times in a row with identical \
arguments. The repeated calls added no new information. Inspect the previous result before \
calling it again: change approach, gather different evidence, or finish the task."
            ));
        }

        Some(format!(
            "{REMINDER_PREFIX}`{name}` has now been called {count} times in a row with identical \
arguments. Calling it again will not help. Stop, review the earlier results, and either try a \
different approach or finish the task.\nRepeated arguments (truncated): {}",
            preview(args)
        ))
    }
}

/// What the guard wants the agent loop to append after a tool result.
#[derive(Default)]
pub struct GuardAction {
    pub reminder: Option<String>,
    pub redirect: Option<String>,
    pub notice: Option<String>,
}

#[derive(Clone, Debug)]
struct Failure {
    tool: String,
    class: &'static str,
    signature: String,
    error: String,
}

/// Per-run result-aware guard. The envelope thresholds come from successful
/// runs in the same workspace; `None` disables that rule.
pub struct TurnGuard {
    enabled: bool,
    repeat: RepeatGuard,
    envelope: Option<usize>,
    steps: usize,
    failures: Vec<Failure>,
    /// Successful-edit markers over the last eight calls, for churn.
    recent_edits: VecDeque<bool>,
    /// Outcomes since the last successful edit; edits reset error density.
    since_edit: VecDeque<bool>,
    redirect_sent: bool,
    notice_sent: bool,
}

impl TurnGuard {
    pub fn new(envelope: Option<usize>) -> Self {
        Self {
            enabled: true,
            repeat: RepeatGuard::new(),
            envelope,
            steps: 0,
            failures: Vec::new(),
            recent_edits: VecDeque::new(),
            since_edit: VecDeque::new(),
            redirect_sent: false,
            notice_sent: false,
        }
    }

    /// A guard for a run where the user disabled loop protection.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::new(None)
        }
    }

    /// Count one model request that asked for tools.
    pub fn begin_step(&mut self) {
        self.steps += 1;
    }

    /// Observe one finished call. Results must arrive in model order.
    pub fn record(&mut self, name: &str, args: &Value, outcome: &ToolOutcome) -> GuardAction {
        if !self.enabled {
            return GuardAction::default();
        }
        let mut action = GuardAction {
            reminder: self.repeat.observe(name, args),
            ..GuardAction::default()
        };
        let class = error_class(name, outcome);
        let running = class == "running";
        let denied = matches!(
            outcome.outcome,
            Some(ProcessOutcome::Denied | ProcessOutcome::Cancelled)
        );
        let failure = !outcome.ok && !running && !denied;
        let edit = outcome.ok && matches!(name, "write_file" | "edit_file" | "apply_patch");

        self.recent_edits.push_back(edit);
        while self.recent_edits.len() > 8 {
            self.recent_edits.pop_front();
        }
        if edit {
            // A successful edit is evidence the run is still making progress.
            self.failures.clear();
            self.since_edit.clear();
        } else {
            self.since_edit.push_back(failure);
            while self.since_edit.len() > 6 {
                self.since_edit.pop_front();
            }
        }
        if failure {
            let signature = failure_signature(name, args, outcome);
            self.failures.push(Failure {
                tool: name.to_string(),
                class,
                signature,
                error: error_summary(name, args, outcome),
            });
        }
        let repeated = self.failures.last().is_some_and(|last| {
            self.failures
                .iter()
                .filter(|failure| failure.signature == last.signature)
                .count()
                >= 2
        });

        let dense_failures = self.since_edit.iter().filter(|failure| **failure).count();
        let dense = dense_failures >= 3;
        let churn = self.recent_edits.iter().filter(|edit| **edit).count() >= 3;
        let over_envelope = self
            .envelope
            .is_some_and(|p90| self.steps as f64 > p90 as f64 * 1.25);
        let envelope_hit = over_envelope && (churn || repeated);

        if !self.redirect_sent && (repeated || dense || envelope_hit) {
            self.redirect_sent = true;
            action.redirect = Some(self.redirect_text());
        }

        if !self.notice_sent
            && self
                .envelope
                .is_some_and(|p90| self.steps as f64 > p90 as f64 * 2.5)
            && churn
            && dense
            && repeated
        {
            self.notice_sent = true;
            action.notice = Some(format!(
                "{REMINDER_PREFIX}this run is far past the usual {p90} steps and is still cycling \
through failures and edits. It is not being stopped automatically. Consider stopping it, \
changing the approach, or asking for help.",
                p90 = self.envelope.unwrap_or_default()
            ));
        }

        action
    }

    fn redirect_text(&self) -> String {
        let attempts: Vec<String> = self
            .failures
            .iter()
            .rev()
            .take(REDIRECT_ATTEMPTS)
            .rev()
            .enumerate()
            .map(|(index, failure)| {
                format!(
                    "{}. `{}` ({}) — {}",
                    index + 1,
                    failure.tool,
                    failure.class,
                    failure.error
                )
            })
            .collect();
        format!(
            "{REMINDER_PREFIX}this approach is not making progress. Recent attempts:\n{}\n\
Repeated failures added no new information. Change approach: inspect the actual error, gather \
different evidence, or simplify the step before retrying. Do not repeat the same command form.",
            attempts.join("\n")
        )
    }
}

fn error_summary(name: &str, args: &Value, outcome: &ToolOutcome) -> String {
    let text = outcome
        .output
        .lines()
        .find(|line| {
            let line = line.trim();
            !line.is_empty()
                && !line.starts_with("Exit code ")
                && !line.starts_with("Command ")
                && !line.starts_with("Background job ")
        })
        .unwrap_or("no output");
    let text = text.chars().take(120).collect::<String>();
    if name == "run_command" {
        format!("`{}` → {text}", command_form(args))
    } else {
        text
    }
}

/// Render JSON with object keys sorted, so property order cannot disguise a repeat.
fn canonical(value: &Value) -> String {
    fn write(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                out.push('{');
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(key).unwrap_or_default());
                    out.push(':');
                    write(map.get(key).unwrap_or(&Value::Null), out);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }

    let mut out = String::new();
    write(value, &mut out);
    out
}

fn preview(args: &Value) -> String {
    let text = args.to_string();
    if text.chars().count() <= PREVIEW_CHARS {
        return text;
    }
    let mut short: String = text.chars().take(PREVIEW_CHARS).collect();
    short.push_str("...");
    short
}

#[cfg(test)]
pub(crate) fn test_outcome(ok: bool, output: &str) -> ToolOutcome {
    if ok {
        ToolOutcome {
            ok,
            output: output.to_string(),
            images: Vec::new(),
            diffs: Vec::new(),
            outcome: Some(ProcessOutcome::Succeeded),
        }
    } else {
        ToolOutcome {
            ok,
            output: output.to_string(),
            images: Vec::new(),
            diffs: Vec::new(),
            outcome: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{RepeatGuard, TurnGuard, test_outcome};

    #[test]
    fn stays_quiet_until_the_third_identical_call() {
        let mut guard = RepeatGuard::new();
        let args = json!({ "path": "src/main.rs" });

        assert!(guard.observe("read_file", &args).is_none());
        assert!(guard.observe("read_file", &args).is_none());
        let reminder = guard.observe("read_file", &args).expect("third call");
        assert!(reminder.contains("3 times"));
        assert!(reminder.contains("read_file"));
        assert!(reminder.starts_with(super::REMINDER_PREFIX));
    }

    #[test]
    fn the_detailed_reminder_quotes_the_arguments() {
        let mut guard = RepeatGuard::new();
        let args = json!({ "command": "cargo test" });

        assert!(guard.observe("run_command", &args).is_none());
        assert!(guard.observe("run_command", &args).is_none());
        assert!(guard.observe("run_command", &args).is_some());
        assert!(guard.observe("run_command", &args).is_none());
        let reminder = guard.observe("run_command", &args).expect("fifth call");
        assert!(reminder.contains("5 times"));
        assert!(reminder.contains("cargo test"));
    }

    #[test]
    fn a_different_call_resets_the_chain() {
        let mut guard = RepeatGuard::new();
        let first = json!({ "path": "src/a.rs" });
        let second = json!({ "path": "src/b.rs" });

        assert!(guard.observe("read_file", &first).is_none());
        assert!(guard.observe("read_file", &first).is_none());
        assert!(guard.observe("read_file", &second).is_none());
        assert!(guard.observe("read_file", &second).is_none());
        assert!(guard.observe("read_file", &second).is_some());
        assert!(guard.observe("list_dir", &second).is_none());
    }

    #[test]
    fn argument_key_order_does_not_break_the_chain() {
        let mut guard = RepeatGuard::new();
        let first = json!({ "a": 1, "b": 2 });
        let reordered = json!({ "b": 2, "a": 1 });

        assert!(guard.observe("write_file", &first).is_none());
        assert!(guard.observe("write_file", &reordered).is_none());
        assert!(guard.observe("write_file", &first).is_some());
    }

    #[test]
    fn same_failure_redirects_once_even_with_different_arguments() {
        let mut guard = TurnGuard::new(None);
        guard.begin_step();
        let first = test_outcome(
            false,
            "Exit code 1.\nlinker: cannot find -lfoo at /tmp/a.rs:1:2",
        );
        let second = test_outcome(
            false,
            "Exit code 1.\nlinker: cannot find -lfoo at /home/b.rs:3:4",
        );

        let one = guard.record("run_command", &json!({"command": "cargo test one"}), &first);
        assert!(one.redirect.is_none());
        let two = guard.record(
            "run_command",
            &json!({"command": "cargo test two"}),
            &second,
        );
        let redirect = two.redirect.expect("second failure redirects");
        assert!(redirect.starts_with(super::REMINDER_PREFIX));
        assert!(redirect.contains("nonzero_exit") || redirect.contains("1."));
        let three = guard.record(
            "run_command",
            &json!({"command": "cargo test three"}),
            &second,
        );
        assert!(three.redirect.is_none(), "only one redirect per turn");
    }

    #[test]
    fn malformed_or_empty_command_arguments_do_not_panic() {
        let mut guard = TurnGuard::new(None);
        let failure = test_outcome(false, "Invalid tool arguments: Invalid \\escape");
        let malformed = guard.record("run_command", &json!("{\"command\":"), &failure);
        assert!(malformed.redirect.is_none());
        let _ = guard.record("run_command", &json!({"command": ""}), &failure);
    }

    #[test]
    fn a_successful_edit_also_resets_error_density() {
        let mut guard = TurnGuard::new(None);
        let failure = test_outcome(false, "error: one");
        guard.record("run_command", &json!({"command": "cargo test"}), &failure);
        guard.record("run_command", &json!({"command": "cargo test"}), &failure);
        guard.record(
            "edit_file",
            &json!({"path": "a.rs"}),
            &test_outcome(true, "edited"),
        );
        for _ in 0..3 {
            guard.record(
                "read_file",
                &json!({"path": "a"}),
                &test_outcome(true, "ok"),
            );
        }
        let action = guard.record(
            "run_command",
            &json!({"command": "cargo test"}),
            &test_outcome(false, "error: two"),
        );
        assert!(action.redirect.is_none());
    }

    #[test]
    fn a_successful_edit_resets_the_failure_chain() {
        let mut guard = TurnGuard::new(None);
        guard.begin_step();
        let failure = test_outcome(false, "error: missing env FOO");
        guard.record("run_command", &json!({"command": "cargo test"}), &failure);
        let edit = test_outcome(true, "ok");
        guard.record("edit_file", &json!({"path": "a.rs"}), &edit);
        let action = guard.record("run_command", &json!({"command": "cargo test"}), &failure);
        assert!(action.redirect.is_none());
        assert!(action.notice.is_none());
    }

    #[test]
    fn denied_commands_do_not_count_as_failures() {
        let mut guard = TurnGuard::new(None);
        guard.begin_step();
        let denied = crate::tools::ToolOutcome {
            ok: false,
            output: "The user denied this command.".into(),
            images: Vec::new(),
            diffs: Vec::new(),
            outcome: Some(crate::tools::ProcessOutcome::Denied),
        };
        for _ in 0..4 {
            let action = guard.record("run_command", &json!({"command": "rm -rf /"}), &denied);
            assert!(action.redirect.is_none());
        }
    }

    #[test]
    fn dense_errors_redirect_without_an_envelope() {
        let mut guard = TurnGuard::new(None);
        let mut redirected = false;
        for index in 0..4 {
            guard.begin_step();
            let failure = test_outcome(false, &format!("error {index}"));
            let action = guard.record(
                "run_command",
                &json!({"command": format!("cargo test {index}")}),
                &failure,
            );
            redirected |= action.redirect.is_some();
        }
        assert!(redirected);
    }

    #[test]
    fn a_stuck_run_gets_one_notice_but_is_not_stopped() {
        let mut guard = TurnGuard::new(Some(2));
        for _ in 0..3 {
            guard.begin_step();
            let _ = guard.record(
                "edit_file",
                &json!({"path": "a.rs"}),
                &test_outcome(true, "edited"),
            );
        }
        let mut notice = None;
        for _ in 0..3 {
            guard.begin_step();
            let action = guard.record(
                "run_command",
                &json!({"command": "cargo test"}),
                &test_outcome(false, "Exit code 1.\nlinker: cannot find -lfoo"),
            );
            notice = notice.or(action.notice);
        }
        let notice = notice.expect("backstop notice");
        assert!(notice.contains("not being stopped automatically"));
        assert!(notice.starts_with(super::REMINDER_PREFIX));
    }

    #[test]
    fn envelope_is_off_with_too_few_samples_and_quiet_without_failures() {
        let mut guard = TurnGuard::new(None);
        for _ in 0..20 {
            guard.begin_step();
            let action = guard.record(
                "read_file",
                &json!({"path": "a"}),
                &test_outcome(true, "ok"),
            );
            assert!(action.redirect.is_none());
            assert!(action.notice.is_none());
        }
    }
}
