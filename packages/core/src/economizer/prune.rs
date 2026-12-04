//! Candidate selection for tool pruning.
//!
//! Pruning is deliberately conservative: only MCP tools and a short list of
//! optional built-ins can ever be proposed, a tool used once is kept forever,
//! and a restored tool never returns to the candidate list.

use std::collections::HashSet;

use crate::store::ToolUsage;

/// Core tools the agent must always be able to call.
const ALWAYS_KEEP: &[&str] = &[
    "assess_change",
    "present_plan",
    "validate_architecture_diff",
    "read_file",
    "write_file",
    "edit_file",
    "apply_patch",
    "list_dir",
    "glob",
    "grep",
    "structural_search",
    "run_command",
    "job_list",
    "job_output",
    "job_kill",
    "skill",
    "history_read",
    "enter_worktree",
    "exit_worktree",
    "likec4_mcp",
];

/// Built-ins that may be pruned after strong evidence.
const OPTIONAL: &[&str] = &["web_search", "web_fetch", "file_outline", "read_image"];

/// The plugin default: at least ten prompts across two sessions.
const PROMPT_THRESHOLD: usize = 10;
const SESSION_THRESHOLD: usize = 2;
/// Consecutive sessions without a call that are strong enough on their own.
const QUIET_SESSIONS: usize = 5;

pub(crate) fn is_protected(tool: &str) -> bool {
    ALWAYS_KEEP.contains(&tool)
}

pub(crate) fn is_candidate_tool(tool: &str) -> bool {
    tool.starts_with("mcp__") || OPTIONAL.contains(&tool)
}

/// Tools that pass the evidence rules. `restored` contains every tool the user
/// has restored (or explicitly kept) and `available` is the current registry.
pub(crate) fn candidates(
    usage: &ToolUsage,
    available: &[String],
    restored: &HashSet<String>,
) -> Vec<String> {
    if usage.sessions < SESSION_THRESHOLD {
        return Vec::new();
    }
    let mut candidates: Vec<String> = available
        .iter()
        .filter(|tool| is_candidate_tool(tool) && !is_protected(tool))
        .filter(|tool| !restored.contains(*tool))
        .filter(|tool| !usage.ever_used.contains(*tool))
        // A tool the registry just gained has no history yet; keep it until a
        // session snapshot proves it was offered and still ignored.
        .filter(|tool| usage.ever_offered.contains(*tool))
        .filter(|tool| {
            let enough_prompts =
                usage.prompts >= PROMPT_THRESHOLD && usage.sessions >= SESSION_THRESHOLD;
            let quiet = usage.session_tools.len() >= QUIET_SESSIONS
                && usage
                    .session_tools
                    .iter()
                    .take(QUIET_SESSIONS)
                    .all(|session| !session.contains(*tool));
            enough_prompts || quiet
        })
        .cloned()
        .collect();
    candidates.sort();
    candidates
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn usage(prompts: usize, sessions: usize, per_session: &[&[&str]]) -> ToolUsage {
        let mut session_tools = Vec::new();
        let mut ever_used = BTreeSet::new();
        let mut ever_offered = BTreeSet::new();
        for tools in per_session {
            let mut set = BTreeSet::new();
            for tool in *tools {
                set.insert(tool.to_string());
                ever_used.insert(tool.to_string());
                ever_offered.insert(tool.to_string());
            }
            session_tools.push(set);
        }
        ToolUsage {
            prompts,
            sessions,
            session_tools,
            ever_used,
            ever_offered,
        }
    }

    #[test]
    fn only_optional_and_mcp_tools_are_candidates() {
        let available = vec![
            "read_file".to_string(),
            "web_fetch".to_string(),
            "mcp__docs__search".to_string(),
        ];
        let mut usage = usage(12, 3, &[&["read_file"], &["read_file"], &["read_file"]]);
        usage.ever_offered.extend(available.iter().cloned());
        let candidates = candidates(&usage, &available, &HashSet::new());
        assert_eq!(candidates, ["mcp__docs__search", "web_fetch"]);
    }

    #[test]
    fn a_tool_used_once_is_never_a_candidate() {
        let available = vec!["web_fetch".to_string()];
        let mut usage = usage(40, 10, &[&["web_fetch"]]);
        usage.ever_offered.extend(available.iter().cloned());
        assert!(candidates(&usage, &available, &HashSet::new()).is_empty());
    }

    #[test]
    fn restored_tools_do_not_return() {
        let available = vec!["web_fetch".to_string()];
        let mut usage = usage(40, 10, &[&[]]);
        usage.ever_offered.extend(available.iter().cloned());
        let restored = HashSet::from(["web_fetch".to_string()]);
        assert!(candidates(&usage, &available, &restored).is_empty());
    }

    #[test]
    fn five_quiet_sessions_are_enough_without_ten_prompts() {
        let available = vec!["mcp__docs__search".to_string()];
        let mut usage = usage(3, 5, &[&[], &[], &[], &[], &[]]);
        usage.ever_offered.extend(available.iter().cloned());
        assert_eq!(
            candidates(&usage, &available, &HashSet::new()),
            ["mcp__docs__search"]
        );
    }

    #[test]
    fn too_few_sessions_never_produce_candidates() {
        let available = vec!["web_fetch".to_string()];
        let usage = usage(40, 1, &[&[]]);
        assert!(candidates(&usage, &available, &HashSet::new()).is_empty());
    }

    #[test]
    fn a_tool_never_offered_before_is_kept_as_new() {
        let available = vec!["mcp__new__search".to_string()];
        let usage = usage(40, 10, &[&[], &[], &[], &[], &[]]);
        assert!(usage.ever_offered.is_empty());
        assert!(candidates(&usage, &available, &HashSet::new()).is_empty());
    }
}
