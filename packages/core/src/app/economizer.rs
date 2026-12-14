//! Settings-facing economizer commands: read-only statistics, explicit tool
//! pruning, fact forgetting, and the cache Refresh boundary.

use std::collections::HashSet;

use serde::Serialize;
use tauri::{AppHandle, State, WebviewWindow};

use crate::SharedState;
use crate::app::windows::workspace_for_window;
use crate::economizer::facts;
use crate::economizer::prune;
use crate::economizer::repo::repo_key;
use crate::store::{EconomizerStats, PrunedTool, RepoFact, Store, now_ms};
use crate::tools::{CancelHandle, ToolRegistry};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EconomizerStatus {
    pub stats: EconomizerStats,
    /// Tools in the current registry that the recent history never called.
    pub unused_tools: Vec<String>,
    /// Tools that pass the evidence rules and are not pruned yet.
    pub candidates: Vec<String>,
    /// Applied and restored tools with their state.
    pub pruned: Vec<PrunedTool>,
    pub facts: Vec<RepoFact>,
    pub cache_hit_rate: Option<f64>,
    pub prefix_changes: usize,
}

struct Snapshot {
    stats: EconomizerStats,
    candidates: Vec<String>,
    pruned: Vec<PrunedTool>,
    facts: Vec<RepoFact>,
    cache_hit_rate: Option<f64>,
    prefix_changes: usize,
}

#[tauri::command]
pub async fn economizer_status(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
) -> Result<EconomizerStatus, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let mut config = state
        .config
        .lock()
        .map_err(|_| "Agent state is unavailable.".to_string())?
        .clone();
    config.workspace = workspace.to_string_lossy().into_owned();
    let store = state.chat.store().clone();
    let repo = repo_key(&workspace);
    let workspace_text = workspace.to_string_lossy().into_owned();
    let mode = config.economizer.tool_prune;
    let micro_skills = config.economizer.micro_skills;

    // Discovery may start MCP servers, so read the registry first; candidate
    // selection needs its exact visible names.
    let registry = registry_tools(&app, &config).await;
    let available = registry.visible_names();
    let scan_available = available.clone();
    let scan_store = store.clone();
    let scan_workspace = workspace_text.clone();
    let scan_repo = repo.clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || {
        scan(
            &scan_store,
            &scan_workspace,
            &scan_repo,
            mode,
            micro_skills,
            scan_available,
        )
    })
    .await
    .map_err(|error| format!("Could not read economizer statistics: {error}"))??;

    let applied: HashSet<&str> = snapshot
        .pruned
        .iter()
        .filter(|tool| tool.state == "pruned")
        .map(|tool| tool.tool.as_str())
        .collect();
    let unused_tools = if snapshot.stats.sessions == 0 {
        Vec::new()
    } else {
        available
            .iter()
            .filter(|tool| {
                !applied.contains(tool.as_str()) && !snapshot.stats.used_tools.contains_key(*tool)
            })
            .cloned()
            .collect()
    };
    Ok(EconomizerStatus {
        stats: snapshot.stats,
        unused_tools,
        candidates: snapshot.candidates,
        pruned: snapshot.pruned,
        facts: snapshot.facts,
        cache_hit_rate: snapshot.cache_hit_rate,
        prefix_changes: snapshot.prefix_changes,
    })
}

fn scan(
    store: &Store,
    workspace: &str,
    repo: &str,
    mode: crate::ToolPruneMode,
    micro_skills: bool,
    available: Vec<String>,
) -> Result<Snapshot, String> {
    if micro_skills {
        // Learning is idempotent; a rescan cannot double-count a session.
        facts::learn(store, workspace, repo)?;
    }
    let stats = store.economizer_stats(workspace)?;
    let usage = store.tool_usage(workspace, 20)?;
    let states = store.pruned_tool_states(repo)?;
    let restored: HashSet<String> = states
        .iter()
        .filter(|tool| tool.state == "restored")
        .map(|tool| tool.tool.clone())
        .collect();
    let pruned: HashSet<String> = states
        .iter()
        .filter(|tool| tool.state == "pruned")
        .map(|tool| tool.tool.clone())
        .collect();
    let candidates = if mode == crate::ToolPruneMode::Propose {
        prune::candidates(&usage, &available, &restored)
            .into_iter()
            .filter(|tool| !pruned.contains(tool))
            .collect()
    } else {
        Vec::new()
    };
    let observation = store.prefix_observation(workspace)?;
    Ok(Snapshot {
        stats,
        candidates,
        pruned: states,
        facts: store.repo_facts(repo)?,
        cache_hit_rate: observation.cache_hit_rate,
        prefix_changes: observation.prefix_changes,
    })
}

async fn registry_tools(app: &AppHandle, config: &crate::AppConfig) -> ToolRegistry {
    let (_handle, cancel) = CancelHandle::new();
    ToolRegistry::with_host_tools(Some(app), config, &cancel).await
}

#[tauri::command]
pub fn economizer_apply_tools(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    tools: Vec<String>,
) -> Result<(), String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let tools = validate_tools(tools)?;
    if tools.is_empty() {
        return Ok(());
    }
    let usage = state
        .chat
        .store()
        .tool_usage(&workspace.to_string_lossy(), 20)?;
    if let Some(tool) = tools.iter().find(|tool| usage.ever_used.contains(*tool)) {
        return Err(format!(
            "`{tool}` has been called in this repository, so it cannot be pruned."
        ));
    }
    if let Some(tool) = tools
        .iter()
        .find(|tool| !usage.ever_offered.contains(*tool))
    {
        return Err(format!(
            "`{tool}` is new to this repository and has no usage history yet."
        ));
    }
    state
        .chat
        .store()
        .prune_tools(&repo_key(&workspace), &tools, now_ms())
}

#[tauri::command]
pub fn economizer_restore_tools(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    tools: Vec<String>,
) -> Result<(), String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let tools = validate_tools(tools)?;
    if tools.is_empty() {
        return Ok(());
    }
    state
        .chat
        .store()
        .restore_tools(&repo_key(&workspace), &tools, now_ms())
}

#[tauri::command]
pub fn economizer_forget_fact(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    fact_id: String,
) -> Result<(), String> {
    let workspace = workspace_for_window(&state, window.label())?;
    let repo = repo_key(&workspace);
    let facts = state.chat.store().repo_facts(&repo)?;
    if !facts.iter().any(|fact| fact.id == fact_id) {
        return Err("That repository fact no longer exists.".into());
    }
    state.chat.store().forget_fact(&fact_id, now_ms())
}

#[tauri::command]
pub fn economizer_refresh_prefix(
    window: WebviewWindow,
    state: State<'_, SharedState>,
) -> Result<usize, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    state
        .chat
        .store()
        .clear_session_prefixes(&workspace.to_string_lossy())
}

fn validate_tools(tools: Vec<String>) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    let mut cleaned = Vec::new();
    for tool in tools {
        let tool = tool.trim().to_string();
        if tool.is_empty() || seen.contains(&tool) {
            continue;
        }
        if prune::is_protected(&tool) || !prune::is_candidate_tool(&tool) {
            return Err(format!("`{tool}` cannot be pruned."));
        }
        seen.insert(tool.clone());
        cleaned.push(tool);
    }
    Ok(cleaned)
}

/// Learn facts when a workspace opens. The result only affects future
/// sessions and the Settings panel.
pub(crate) fn learn_workspace(state: &crate::AppState, workspace: &std::path::Path) {
    let store = state.chat.store().clone();
    let workspace = workspace.to_string_lossy().into_owned();
    let repo = repo_key(std::path::Path::new(&workspace));
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = facts::learn(&store, &workspace, &repo) {
            crate::shared::log::key(format_args!(
                "[oaklet] could not learn repository facts: {error}"
            ));
        }
    });
}
