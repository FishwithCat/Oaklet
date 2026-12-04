//! Session prompt-prefix snapshot.
//!
//! The tools array and learned facts are frozen on the first run of a session.
//! Later runs reuse the same bytes, so the provider's prefix cache is not
//! invalidated by a background rescan. New sessions, model changes, and an
//! explicit Refresh are the only cold boundaries.

use crate::store::{SessionPrefix, Store};
use crate::tools::ToolRegistry;

use super::facts;

pub(crate) struct AppliedPrefix {
    /// Facts text to append to every system prompt in this session.
    pub facts: String,
    /// The frozen deny list, reapplied if tools are rebuilt mid-session.
    pub pruned: Vec<String>,
}

/// Load the session's frozen tools/facts, creating the snapshot when needed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare(
    store: &Store,
    session_id: &str,
    model: &str,
    workspace: &str,
    repo: &str,
    tools: &mut ToolRegistry,
    micro_skills: bool,
    tool_prune: bool,
) -> Result<AppliedPrefix, String> {
    let existing = store.session_prefix(session_id)?;
    if let Some(prefix) = existing
        && prefix.model == model
    {
        let pruned = if tool_prune {
            prefix.pruned
        } else {
            Vec::new()
        };
        let facts = if micro_skills {
            prefix.facts
        } else {
            String::new()
        };
        tools.set_pruned(pruned.clone());
        return Ok(AppliedPrefix { facts, pruned });
    }

    let available = tools.names();
    let pruned: Vec<String> = if tool_prune {
        store
            .pruned_tool_names(repo)?
            .into_iter()
            .filter(|tool| available.contains(tool))
            .collect()
    } else {
        Vec::new()
    };
    tools.set_pruned(pruned.clone());

    let facts = if micro_skills {
        facts::learn(store, workspace, repo)?;
        facts::render(&facts::active(store, repo)?)
    } else {
        String::new()
    };

    let prefix = SessionPrefix {
        session_id: session_id.to_string(),
        model: model.to_string(),
        tool_set: tools.visible_names(),
        pruned: pruned.clone(),
        facts: facts.clone(),
        created_at: crate::store::now_ms(),
        prefix_hash: String::new(),
        prefix_changes: 0,
    };
    store.save_session_prefix(&prefix)?;
    Ok(AppliedPrefix { facts, pruned })
}

/// Hash the exact model/tools/system bytes and record changes for observation.
pub(crate) fn observe(
    store: &Store,
    session_id: &str,
    model: &str,
    tools: &ToolRegistry,
    system: &str,
) -> Result<usize, String> {
    let hash = hash_bytes(&format!("{model}\n{}\n{system}", tools.schemas()));
    let (previous, changes) = store.observe_prefix(session_id, &hash)?;
    if !previous.is_empty() && previous != hash {
        crate::shared::log::key(format_args!(
            "[oaklet] prefix changed: system prompt or tools (session {session_id})"
        ));
    }
    Ok(changes)
}

fn hash_bytes(text: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::hash_bytes;

    #[test]
    fn prefix_hash_is_stable_for_identical_bytes() {
        let first = hash_bytes("deepseek-flash\n[]\nsystem");
        assert_eq!(first, hash_bytes("deepseek-flash\n[]\nsystem"));
        assert_ne!(first, hash_bytes("deepseek-flash\n[{}]\nsystem"));
        assert_ne!(first, hash_bytes("deepseek-flash\n[]\nsystem changed"));
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    use crate::store::Store;
    use crate::tools::ToolRegistry;

    #[test]
    fn a_session_freezes_its_tool_set_until_refresh_or_model_change() {
        let store = Store::in_memory().unwrap();
        store.create_session("s", "/work/a", 1).unwrap();
        store
            .prune_tools("/repo", &["file_outline".to_string()], 2)
            .unwrap();

        let mut tools = ToolRegistry::new();
        prepare(
            &store, "s", "m1", "/work/a", "/repo", &mut tools, false, true,
        )
        .unwrap();
        assert!(!tools.visible_names().contains(&"file_outline".to_string()));

        // A later workspace prune must not change the frozen session.
        store
            .prune_tools("/repo", &["read_image".to_string()], 3)
            .unwrap();
        let mut same = ToolRegistry::new();
        prepare(
            &store, "s", "m1", "/work/a", "/repo", &mut same, false, true,
        )
        .unwrap();
        assert!(!same.visible_names().contains(&"file_outline".to_string()));
        assert!(same.visible_names().contains(&"read_image".to_string()));

        // A model change is a cold boundary and rebuilds the snapshot.
        let mut changed = ToolRegistry::new();
        prepare(
            &store,
            "s",
            "m2",
            "/work/a",
            "/repo",
            &mut changed,
            false,
            true,
        )
        .unwrap();
        assert!(
            !changed
                .visible_names()
                .contains(&"file_outline".to_string())
        );
        assert!(!changed.visible_names().contains(&"read_image".to_string()));

        // Refresh clears the snapshot even for the same model.
        store.clear_session_prefixes("/work/a").unwrap();
        store
            .restore_tools(
                "/repo",
                &["file_outline".to_string(), "read_image".to_string()],
                4,
            )
            .unwrap();
        let mut refreshed = ToolRegistry::new();
        prepare(
            &store,
            "s",
            "m2",
            "/work/a",
            "/repo",
            &mut refreshed,
            false,
            true,
        )
        .unwrap();
        assert!(
            refreshed
                .visible_names()
                .contains(&"file_outline".to_string())
        );
        assert!(
            refreshed
                .visible_names()
                .contains(&"read_image".to_string())
        );
    }
}
