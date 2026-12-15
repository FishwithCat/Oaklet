//! Command-form classification and error normalization shared by the loop
//! guard and the micro-skill learner.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::tools::ToolOutcome;

/// The complete command form, including a separate argument vector.
pub(crate) fn command_form(args: &Value) -> String {
    let command = args
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let arguments = args
        .get("arguments")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    if arguments.is_empty() {
        command.to_string()
    } else if command.is_empty() {
        arguments
    } else {
        format!("{command} {arguments}")
    }
}

/// Keep leading environment assignments but hide their values before a command
/// form is persisted as a repository fact.
pub(crate) fn redact_env(form: &str) -> String {
    let mut redacting = true;
    form.split_whitespace()
        .map(|word| {
            if redacting
                && matches!(
                    word,
                    "sudo" | "env" | "time" | "nice" | "command" | "exec" | "nohup"
                )
            {
                return word.to_string();
            }
            if redacting
                && let Some((key, _)) = word.split_once('=')
                && !key.is_empty()
                && key
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            {
                return format!("{key}=<redacted>");
            }
            redacting = false;
            word.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A short, stable classification of what a command is trying to do.
pub(crate) fn intent(form: &str) -> Option<&'static str> {
    let words: Vec<&str> = form.split_whitespace().collect();
    let mut index = 0;
    // Skip environment assignments and wrappers that do not change the intent.
    while index < words.len() {
        let word = words[index];
        if word.contains('=') {
            index += 1;
            continue;
        }
        if matches!(
            word,
            "sudo" | "env" | "time" | "nice" | "command" | "exec" | "nohup"
        ) {
            index += 1;
            continue;
        }
        break;
    }
    let program = words.get(index).copied().unwrap_or_default();
    let program = program
        .rsplit_once('/')
        .map(|(_, name)| name)
        .unwrap_or(program);
    let rest = words.get(index.saturating_add(1)..).unwrap_or_default();
    let has = |needle: &str| rest.contains(&needle);
    let position = |needle: &str| rest.iter().position(|word| *word == needle);

    match program {
        "cargo" => match rest.first().copied() {
            Some("test" | "nextest" | "bench") => Some("test"),
            Some("build" | "check" | "rustc") => Some("build"),
            Some("clippy" | "fmt") => Some("lint"),
            Some("install") => Some("install"),
            _ => None,
        },
        "rustc" => Some("build"),
        "pytest" | "py.test" | "tox" | "nox" => Some("test"),
        "python" | "python3" | "py" => {
            if has("pytest") || has("unittest") {
                Some("test")
            } else if has("mypy") || has("pyright") {
                Some("typecheck")
            } else if has("pip") || has("poetry") || has("uv") {
                if has("install") || has("add") {
                    Some("install")
                } else if has("run") && has("pytest") {
                    Some("test")
                } else {
                    None
                }
            } else {
                None
            }
        }
        "pip" | "pip3" => (has("install")).then_some("install"),
        "poetry" | "uv" => match rest.first().copied() {
            Some("install" | "add" | "sync") => Some("install"),
            Some("run") if has("pytest") => Some("test"),
            _ => None,
        },
        "ruff" | "flake8" | "pylint" | "black" | "isort" => Some("lint"),
        "mypy" | "pyright" => Some("typecheck"),
        "npm" | "pnpm" | "yarn" | "bun" => match rest.first().copied() {
            Some("test") => Some("test"),
            Some("install" | "i" | "add" | "ci") => Some("install"),
            Some("build") => Some("build"),
            Some("lint" | "format") => Some("lint"),
            Some("run") => match rest.get(1).copied() {
                Some("test") => Some("test"),
                Some("build") => Some("build"),
                Some("lint") => Some("lint"),
                Some("typecheck" | "type-check" | "tsc") => Some("typecheck"),
                _ => None,
            },
            Some("exec") => match rest.get(1).copied() {
                Some("jest" | "vitest" | "mocha") => Some("test"),
                Some("tsc") => Some("typecheck"),
                Some("eslint" | "prettier") => Some("lint"),
                _ => None,
            },
            _ => None,
        },
        "npx" | "bunx" => match rest.first().copied() {
            Some("jest" | "vitest" | "mocha") => Some("test"),
            Some("tsc") => Some("typecheck"),
            Some("eslint" | "prettier") => Some("lint"),
            Some("playwright") => Some("test"),
            _ => None,
        },
        "jest" | "vitest" | "mocha" | "playwright" => Some("test"),
        "tsc" => Some("typecheck"),
        "eslint" | "prettier" => Some("lint"),
        "go" => match rest.first().copied() {
            Some("test" | "bench") => Some("test"),
            Some("build") => Some("build"),
            Some("install" | "get" | "mod") => Some("install"),
            Some("vet") => Some("lint"),
            _ => None,
        },
        "make" | "just" | "task" => match rest.first().copied() {
            Some("test" | "check") => Some("test"),
            Some("build") => Some("build"),
            Some("lint" | "fmt") => Some("lint"),
            _ => None,
        },
        "mvn" | "gradle" | "./gradlew" | "gradlew" => match rest.first().copied() {
            Some("test" | "check") => Some("test"),
            Some("build" | "assemble" | "compile") => Some("build"),
            _ => None,
        },
        "dotnet" => match rest.first().copied() {
            Some("test") => Some("test"),
            Some("build") => Some("build"),
            _ => None,
        },
        "rspec" | "phpunit" => Some("test"),
        "mix" => (rest.first() == Some(&"test")).then_some("test"),
        "stack" | "cabal" => (position("test").is_some()).then_some("test"),
        _ => None,
    }
}

/// First meaningful command word, used as a stable fallback signature.
pub(crate) fn command_head(form: &str) -> String {
    form.split_whitespace()
        .find(|word| !word.contains('='))
        .unwrap_or_default()
        .rsplit_once('/')
        .map(|(_, name)| name.to_string())
        .unwrap_or_else(|| {
            form.split_whitespace()
                .find(|word| !word.contains('='))
                .unwrap_or_default()
                .to_string()
        })
}

/// Environment-shaped failures that a different command form can avoid.
pub(crate) fn is_environment_class(class: &str) -> bool {
    matches!(
        class,
        "command_not_found"
            | "missing_module"
            | "missing_path"
            | "permission_denied"
            | "missing_env"
    )
}

pub(crate) fn error_class(tool: &str, outcome: &ToolOutcome) -> &'static str {
    use crate::tools::ProcessOutcome;
    if let Some(process) = &outcome.outcome {
        match process {
            ProcessOutcome::TimedOut => return "timeout",
            ProcessOutcome::Cancelled => return "cancelled",
            ProcessOutcome::Denied => return "denied",
            ProcessOutcome::Running { .. } => return "running",
            ProcessOutcome::Exited { .. } | ProcessOutcome::Signaled { .. } => {}
            ProcessOutcome::Succeeded => {
                if outcome.ok {
                    return "ok";
                }
            }
        }
    }
    if outcome.ok {
        return "ok";
    }
    classify_text(&outcome.output, tool)
}

fn classify_text(text: &str, tool: &str) -> &'static str {
    let lower = text.to_lowercase();
    if lower.contains("command not found")
        || lower.contains("not recognized as an internal or external command")
        || lower.contains("no such file or directory") && lower.contains("exec")
    {
        "command_not_found"
    } else if lower.contains("modulenotfounderror")
        || lower.contains("no module named")
        || lower.contains("module not found")
    {
        "missing_module"
    } else if lower.contains("enoent") || lower.contains("no such file or directory") {
        "missing_path"
    } else if lower.contains("eacces")
        || lower.contains("permission denied")
        || lower.contains("operation not permitted")
    {
        "permission_denied"
    } else if lower.contains("missing env")
        || lower.contains("environment variable")
        || lower.contains("env var")
        || lower.contains("is not set")
    {
        "missing_env"
    } else if lower.contains("error[e")
        || lower.contains("error ts")
        || lower.contains("compilation failed")
        || lower.contains("compile error")
    {
        "compile_error"
    } else if lower.contains("assertion failed")
        || lower.contains("test failed")
        || lower.contains("tests failed")
        || lower.contains("failures:")
    {
        "test_failure"
    } else if tool == "run_command" {
        "nonzero_exit"
    } else {
        "tool_error"
    }
}

/// Stable identity for a repeated failure. Command failures use the command
/// intent plus the normalized error line; other tools use name plus category.
pub(crate) fn failure_signature(tool: &str, args: &Value, outcome: &ToolOutcome) -> String {
    if tool == "run_command" {
        let form = command_form(args);
        let intent = intent(&form)
            .map(str::to_string)
            .unwrap_or_else(|| command_head(&form));
        format!(
            "{intent}\u{0}{}",
            normalized_error_line(&outcome.output, outcome)
        )
    } else {
        format!("{tool}\u{0}{}", error_class(tool, outcome))
    }
}

/// First real error line, with volatile paths, positions, addresses, durations,
/// and ANSI escapes removed.
pub(crate) fn normalized_error_line(output: &str, outcome: &ToolOutcome) -> String {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || is_summary_line(trimmed) {
            continue;
        }
        return normalize(trimmed);
    }
    if let Some(process) = &outcome.outcome {
        return format!("{process:?}");
    }
    "unknown error".to_string()
}

fn is_summary_line(line: &str) -> bool {
    line == "Command succeeded."
        || line.starts_with("Exit code ")
        || line.starts_with("Command terminated by signal ")
        || line == "Command timed out."
        || line == "Command cancelled."
        || line == "Command denied."
        || line.starts_with("Background job ")
}

fn normalize(line: &str) -> String {
    static ANSI: OnceLock<Regex> = OnceLock::new();
    static PATH: OnceLock<Regex> = OnceLock::new();
    static LINE_COL: OnceLock<Regex> = OnceLock::new();
    static HEX: OnceLock<Regex> = OnceLock::new();
    static DURATION: OnceLock<Regex> = OnceLock::new();

    let ansi = ANSI.get_or_init(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").expect("ansi regex"));
    let path = PATH
        .get_or_init(|| Regex::new(r#"(?:[A-Za-z]:)?(?:[\\/][^\s:'"]+)+"#).expect("path regex"));
    let line_col =
        LINE_COL.get_or_init(|| Regex::new(r":\d+(?::\d+)?").expect("line/column regex"));
    let hex = HEX.get_or_init(|| Regex::new(r"0x[0-9A-Fa-f]+").expect("hex regex"));
    let duration = DURATION.get_or_init(|| {
        Regex::new(r"(?i)\b\d+(?:\.\d+)?\s*(?:ms|s|sec|secs|seconds)\b").expect("duration regex")
    });

    let text = ansi.replace_all(line, "");
    let text = path.replace_all(&text, "<path>");
    let text = line_col.replace_all(&text, "");
    let text = hex.replace_all(&text, "<hex>");
    let text = duration.replace_all(&text, "<duration>");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(180).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::guard::test_outcome;
    use super::*;

    #[test]
    fn classifies_common_command_intents() {
        assert_eq!(intent("cargo test --workspace"), Some("test"));
        assert_eq!(intent("cargo clippy --all-targets"), Some("lint"));
        assert_eq!(intent("npm run build"), Some("build"));
        assert_eq!(intent("pnpm install"), Some("install"));
        assert_eq!(intent("python -m pytest -q"), Some("test"));
        assert_eq!(intent("python -m pip install -e ."), Some("install"));
        assert_eq!(intent("go test ./..."), Some("test"));
        assert_eq!(intent("npx tsc --noEmit"), Some("typecheck"));
        assert_eq!(intent("ls -la"), None);
    }

    #[test]
    fn empty_command_form_has_no_intent() {
        assert_eq!(intent(""), None);
        assert_eq!(intent("   "), None);
    }

    #[test]
    fn normalizes_volatile_error_lines() {
        let outcome = test_outcome(false, "error at /tmp/x/src/main.rs:12:4 after 35ms");
        let line = normalized_error_line(&outcome.output, &outcome);
        assert!(!line.contains("/tmp/x"));
        assert!(!line.contains(":12:4"));
        assert!(!line.contains("35ms"));
        assert!(line.contains("error at"));
    }

    #[test]
    fn skips_the_exit_summary_before_the_real_error() {
        let outcome = test_outcome(
            false,
            "Exit code 1.\nerror: could not compile `oaklet` (bin \"oaklet\")",
        );
        assert_eq!(
            normalized_error_line(&outcome.output, &outcome),
            "error: could not compile `oaklet` (bin \"oaklet\")"
        );
    }

    #[test]
    fn same_command_intent_and_error_share_a_signature() {
        let first = test_outcome(
            false,
            "Exit code 1.\nlinker: cannot find -lfoo at /tmp/a.rs:2:3",
        );
        let second = test_outcome(
            false,
            "Exit code 1.\nlinker: cannot find -lfoo at /home/b.rs:9:1",
        );
        let a = failure_signature("run_command", &json!({"command": "cargo test one"}), &first);
        let b = failure_signature(
            "run_command",
            &json!({"command": "cargo test two"}),
            &second,
        );
        assert_eq!(a, b);
    }

    #[test]
    fn redacts_leading_environment_values() {
        assert_eq!(
            redact_env("TOKEN=secret API_KEY=other cargo test"),
            "TOKEN=<redacted> API_KEY=<redacted> cargo test"
        );
        assert_eq!(
            redact_env("cargo test --features=a=b"),
            "cargo test --features=a=b"
        );
    }

    #[test]
    fn classifies_environment_errors() {
        assert_eq!(
            error_class(
                "run_command",
                &test_outcome(false, "pytest: command not found")
            ),
            "command_not_found"
        );
        assert_eq!(
            error_class(
                "run_command",
                &test_outcome(false, "ModuleNotFoundError: No module named x")
            ),
            "missing_module"
        );
        assert!(is_environment_class("missing_path"));
        assert!(!is_environment_class("test_failure"));
    }
}
