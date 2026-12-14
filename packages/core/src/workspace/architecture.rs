//! Workspace architecture discovery and data-only LikeC4 preview loading.
//!
//! Discovery walks the selected workspace with the same ignore rules as the
//! repository. Loading reads the model sources, hands them to a pinned Node
//! helper over stdin, and returns the layouted JSON the React renderer needs.
//! The helper never reads the workspace or executes workspace configuration.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, State, WebviewWindow};

use crate::SharedState;
use crate::tools::Workspace;

mod cache;
mod compiler;
mod discovery;
mod runtime;

use compiler::run_helper;
use discovery::{digest_sources, discover_models, normalize_root, read_sources};
use runtime::{runtime_status, runtime_status_for};

pub use cache::{ArchitectureCache, cancel_all, cancel_workspace};
pub(crate) use cache::{CachedModel, LoadTicket};
pub(crate) use compiler::{HelperResponse, read_capped, run_helper_watch};
pub use discovery::prompt_model_sources;
pub(crate) use runtime::{find_helper, find_node, run_node};

pub const DEFAULT_MODEL_PATH: &str = "architecture/model.c4";

const MAX_DIAGNOSTICS: usize = 50;
const MAX_DIAGNOSTIC_CHARS: usize = 2_000;
pub(crate) const MAX_SOURCE_FILE_BYTES: u64 = 1_000_000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    pub ready: bool,
    pub node: Option<String>,
    pub node_version: Option<String>,
    pub helper: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRoot {
    pub root: String,
    pub sources: Vec<String>,
    pub config: Option<String>,
    pub unsupported_config: Option<String>,
}

/// The model a planning run should validate against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanningScope {
    pub model_root: String,
    pub include_ignored: bool,
}

/// Current sources of the selected model plus the digest they produced.
#[derive(Debug)]
pub(crate) struct PlanningModel {
    pub(crate) root: String,
    pub(crate) sources: std::collections::BTreeMap<String, String>,
    pub(crate) digest: String,
    pub(crate) warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovery {
    pub workspace: String,
    pub models: Vec<ModelRoot>,
    pub default_path: String,
    pub runtime: RuntimeStatus,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceInfo {
    pub path: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewInfo {
    pub id: String,
    pub title: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub column: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadResult {
    pub workspace: String,
    pub root: String,
    pub sources: Vec<SourceInfo>,
    pub views: Arc<Vec<ViewInfo>>,
    pub model: Option<Arc<Value>>,
    pub diagnostics: Vec<Diagnostic>,
    pub stale: bool,
    pub cached: bool,
    pub source_digest: String,
    pub error: Option<String>,
    pub warnings: Vec<String>,
}

struct LoadBase {
    workspace: String,
    root: String,
    sources: Vec<SourceInfo>,
    digest: String,
    warnings: Vec<String>,
}

pub fn discover(
    app: &AppHandle,
    workspace_path: &Path,
    include_ignored: bool,
) -> Result<Discovery, String> {
    let workspace = Workspace::new(&workspace_path.to_string_lossy())?;
    let (models, warnings) = discover_models(&workspace, include_ignored)?;
    Ok(Discovery {
        workspace: workspace.root().to_string_lossy().into_owned(),
        models,
        default_path: DEFAULT_MODEL_PATH.into(),
        runtime: runtime_status(app),
        warnings,
    })
}

pub async fn load(
    app: AppHandle,
    shared: Arc<crate::AppState>,
    workspace_path: PathBuf,
    requested_root: String,
    include_ignored: bool,
) -> Result<LoadResult, String> {
    let workspace = Workspace::new(&workspace_path.to_string_lossy())?;
    let workspace_text = workspace.root().to_string_lossy().into_owned();
    let root = normalize_root(&requested_root);
    let ticket = LoadTicket::new(shared.clone(), workspace_text.clone())?;

    let workspace_for_scan = workspace.clone();
    let (models, warnings) = tauri::async_runtime::spawn_blocking(move || {
        discover_models(&workspace_for_scan, include_ignored)
    })
    .await
    .map_err(|error| format!("Could not scan the workspace: {error}"))??;

    let Some(model) = models.into_iter().find(|model| model.root == root) else {
        return Err(format!(
            "The architecture model root was not found: {requested_root}"
        ));
    };

    let workspace_for_read = workspace.clone();
    let model_for_read = model.clone();
    let (source_map, sources) = tauri::async_runtime::spawn_blocking(move || {
        read_sources(&workspace_for_read, &model_for_read)
    })
    .await
    .map_err(|error| format!("Could not read the architecture model: {error}"))??;
    let digest = digest_sources(&source_map);
    ticket.require_current()?;
    if let Ok(mut cache) = shared.architecture.lock() {
        cache.selected.insert(
            workspace_text.clone(),
            PlanningScope {
                model_root: model.root.clone(),
                include_ignored,
            },
        );
    }

    let cached_match = {
        let cache = shared
            .architecture
            .lock()
            .map_err(|_| "Architecture state is unavailable.".to_string())?;
        cached_for(&cache, &workspace_text, &model.root)
    };

    if let Some(cached) = cached_match.as_ref()
        && cached.digest == digest
    {
        return Ok(LoadResult {
            workspace: workspace_text,
            root: model.root,
            sources,
            views: cached.views.clone(),
            model: Some(cached.model.clone()),
            diagnostics: Vec::new(),
            stale: false,
            cached: true,
            source_digest: digest,
            error: None,
            warnings,
        });
    }

    let base = LoadBase {
        workspace: workspace_text,
        root: model.root,
        sources,
        digest,
        warnings,
    };

    let node = find_node();
    let helper = find_helper(Some(&app));
    let runtime = runtime_status_for(node.as_deref(), helper.as_deref());
    if !runtime.ready {
        return Ok(fallback_result(
            base,
            cached_match,
            Vec::new(),
            Some(format!(
                "LikeC4 preview is unavailable. {}",
                runtime.message
            )),
        ));
    }

    let Some(node) = node else {
        return Ok(fallback_result(
            base,
            cached_match,
            Vec::new(),
            Some(
                "The bundled Node.js runtime is missing. Reinstall Oaklet, or set OAKLET_NODE."
                    .into(),
            ),
        ));
    };
    let Some(helper) = helper else {
        return Ok(fallback_result(
            base,
            cached_match,
            Vec::new(),
            Some(
                "The LikeC4 compiler helper is missing. Reinstall Oaklet or set OAKLET_ARCHITECTURE_HELPER."
                    .into(),
            ),
        ));
    };

    ticket.require_current()?;

    let request = serde_json::json!({
        "version": 1,
        "sources": source_map,
    });
    let outcome = run_helper(&node, &helper, &request, ticket.cancel.clone()).await;

    ticket.require_current()?;

    let mut cache = shared
        .architecture
        .lock()
        .map_err(|_| "Architecture state is unavailable.".to_string())?;
    if cache
        .loads
        .get(&ticket.workspace)
        .is_none_or(|slot| slot.generation != ticket.generation)
    {
        return Err("Architecture load was superseded by a newer request.".into());
    }

    match outcome {
        Ok(response) if response.ok => {
            let Some(model_data) = response.model else {
                return Ok(fallback_result(
                    base,
                    cached_match,
                    cap_diagnostics(response.diagnostics),
                    Some("LikeC4 did not produce a layouted model.".into()),
                ));
            };
            if model_data.get("_stage").and_then(Value::as_str) != Some("layouted") {
                return Ok(fallback_result(
                    base,
                    cached_match,
                    cap_diagnostics(response.diagnostics),
                    Some("LikeC4 returned a model that was not layouted.".into()),
                ));
            }

            let model_data = Arc::new(model_data);
            let views = Arc::new(response.views);
            cache.cached.insert(
                (base.workspace.clone(), base.root.clone()),
                CachedModel {
                    workspace: base.workspace.clone(),
                    root: base.root.clone(),
                    digest: base.digest.clone(),
                    model: model_data.clone(),
                    views: views.clone(),
                },
            );
            Ok(LoadResult {
                workspace: base.workspace,
                root: base.root,
                sources: base.sources,
                views,
                model: Some(model_data),
                diagnostics: Vec::new(),
                stale: false,
                cached: false,
                source_digest: base.digest,
                error: None,
                warnings: base.warnings,
            })
        }
        Ok(response) => Ok(fallback_result(
            base,
            cached_match,
            cap_diagnostics(response.diagnostics),
            Some(
                response
                    .error
                    .unwrap_or_else(|| "LikeC4 reported errors in the architecture model.".into()),
            ),
        )),
        Err(error) => Ok(fallback_result(base, cached_match, Vec::new(), Some(error))),
    }
}

/// Resolve one model for a planning run and read the exact sources a draft will
/// be validated against.
pub(crate) fn planning_model(
    workspace: &Workspace,
    requested: Option<&PlanningScope>,
) -> Result<PlanningModel, String> {
    let include_ignored = requested.is_some_and(|scope| scope.include_ignored);
    let (models, warnings) = discover_models(workspace, include_ignored)?;
    if models.is_empty() {
        return Err("No LikeC4 architecture model was found in this workspace.".into());
    }

    let requested_root = requested.map(|scope| normalize_root(&scope.model_root));
    let model = match requested_root.as_deref() {
        Some(root) => models
            .iter()
            .find(|model| model.root == root)
            .ok_or_else(|| {
                format!(
                    "The selected architecture model root was not found: {root}. Available models: {}.",
                    model_roots(&models)
                )
            })?,
        None if models.len() == 1 => &models[0],
        None => {
            return Err(format!(
                "This workspace has multiple LikeC4 models ({}). Ask the user to choose one in the Architecture panel, then retry.",
                model_roots(&models)
            ));
        }
    };

    let (sources, _) = read_sources(workspace, model)?;
    let digest = digest_sources(&sources);
    Ok(PlanningModel {
        root: model.root.clone(),
        sources,
        digest,
        warnings,
    })
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCompare {
    pub model_root: String,
    pub source_digest: String,
    pub view_id: String,
    /// Layouted model with only the compare view, ready for the diagram.
    pub model: Value,
    /// Layouted compare view with `diffStatus` on added, removed, and modified items.
    pub view: Value,
}

/// Lay out one affected view for the plan review card.
///
/// The saved draft is recompiled against the current sources, and the call is
/// refused when the model no longer matches the plan's baseline. The desktop
/// binds the result to the same plan version before rendering it.
pub(crate) async fn plan_compare(
    app: &AppHandle,
    workspace_path: &Path,
    validation: &crate::store::PlanValidation,
    view_id: &str,
) -> Result<PlanCompare, String> {
    let changed_view = validation
        .diff
        .as_ref()
        .and_then(|diff| diff.get("views"))
        .and_then(Value::as_array)
        .is_some_and(|views| {
            views
                .iter()
                .any(|view| view.get("id").and_then(Value::as_str) == Some(view_id))
        });
    if !changed_view {
        return Err("This view is not part of the plan's architecture diff.".into());
    }
    if validation.dsl.trim().is_empty() {
        return Err("This plan has no architecture draft to preview.".into());
    }

    let workspace = Workspace::new(&workspace_path.to_string_lossy())?;
    let scope = PlanningScope {
        model_root: validation.model_root.clone(),
        include_ignored: validation.include_ignored,
    };
    let expected = validation.source_digest.clone();
    let model =
        tauri::async_runtime::spawn_blocking(move || planning_model(&workspace, Some(&scope)))
            .await
            .map_err(|error| format!("Could not read the architecture model: {error}"))??;
    if model.digest != expected {
        return Err(
            "The architecture model changed after this plan was validated. Ask for an updated plan, then preview the new version."
                .into(),
        );
    }

    let Some(node) = find_node() else {
        return Err(
            "LikeC4 preview requires the bundled Node.js runtime. Reinstall Oaklet, or set OAKLET_NODE."
                .into(),
        );
    };
    let Some(helper) = find_helper(Some(app)) else {
        return Err("The LikeC4 compiler helper is missing. Reinstall Oaklet.".into());
    };
    let model_root = model.root.clone();
    let draft = crate::tools::draft_path(&model.root, &model.sources);
    let request = serde_json::json!({
        "version": 1,
        "sources": model.sources,
        "diff": { "path": draft, "text": validation.dsl },
        "compare": { "viewId": view_id },
    });
    let response = run_helper(&node, &helper, &request, Arc::new(AtomicBool::new(false))).await?;
    if !response.ok {
        return Err(response
            .error
            .unwrap_or_else(|| "LikeC4 could not build the compare view.".into()));
    }
    let Some(view) = response.view else {
        return Err("LikeC4 did not return a compare view.".into());
    };
    let Some(model) = response.model else {
        return Err("LikeC4 did not return the model for the compare view.".into());
    };
    Ok(PlanCompare {
        model_root,
        source_digest: expected,
        view_id: view_id.to_string(),
        model,
        view,
    })
}

fn model_roots(models: &[ModelRoot]) -> String {
    models
        .iter()
        .map(|model| format!("`{}`", model.root))
        .collect::<Vec<_>>()
        .join(", ")
}

fn fallback_result(
    base: LoadBase,
    cached: Option<CachedModel>,
    diagnostics: Vec<Diagnostic>,
    error: Option<String>,
) -> LoadResult {
    let (model, views) = match cached {
        Some(cached) => (Some(cached.model), cached.views),
        None => (None, Arc::default()),
    };
    let stale = model.is_some();
    LoadResult {
        workspace: base.workspace,
        root: base.root,
        sources: base.sources,
        views,
        model,
        diagnostics,
        stale,
        cached: false,
        source_digest: base.digest,
        error,
        warnings: base.warnings,
    }
}

fn cached_for(cache: &ArchitectureCache, workspace: &str, root: &str) -> Option<CachedModel> {
    cache
        .cached
        .get(&(workspace.to_string(), root.to_string()))
        .filter(|cached| cached.workspace == workspace && cached.root == root)
        .cloned()
}

fn cap_diagnostics(diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    diagnostics
        .into_iter()
        .take(MAX_DIAGNOSTICS)
        .map(|mut diagnostic| {
            diagnostic.message = crate::tools::cap(diagnostic.message, MAX_DIAGNOSTIC_CHARS);
            diagnostic
        })
        .collect()
}

#[tauri::command]
pub(crate) async fn architecture_discover(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    include_ignored: bool,
    workspace: Option<String>,
) -> Result<Discovery, String> {
    let workspace =
        crate::chat::worktree::view_directory(&state, window.label(), workspace.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || discover(&app, &workspace, include_ignored))
        .await
        .map_err(|error| format!("Could not scan the workspace: {error}"))?
}

#[tauri::command]
pub(crate) async fn architecture_load(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, SharedState>,
    root: String,
    include_ignored: bool,
    workspace: Option<String>,
) -> Result<LoadResult, String> {
    let workspace =
        crate::chat::worktree::view_directory(&state, window.label(), workspace.as_deref())?;
    let shared = state.inner().clone();
    load(app, shared, workspace, root, include_ignored).await
}

#[cfg(test)]
mod tests;
