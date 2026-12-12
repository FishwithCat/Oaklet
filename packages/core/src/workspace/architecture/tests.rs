use std::collections::HashMap;
use std::sync::atomic::Ordering;

use super::runtime::helper_ready;
use super::*;
use crate::tools::test_support::temp_root;

fn cached_model(workspace: &str, root: &str) -> CachedModel {
    CachedModel {
        workspace: workspace.into(),
        root: root.into(),
        digest: "digest".into(),
        model: Arc::new(serde_json::json!({ "_stage": "layouted", "views": {} })),
        views: Arc::new(vec![ViewInfo {
            id: "index".into(),
            title: "System context".into(),
            kind: "element".into(),
        }]),
    }
}

#[test]
fn cache_only_matches_the_same_workspace_and_model_root() {
    let cache = ArchitectureCache {
        cached: HashMap::from([(
            ("/workspace".into(), "architecture".into()),
            cached_model("/workspace", "architecture"),
        )]),
        ..Default::default()
    };

    let first = cached_for(&cache, "/workspace", "architecture").unwrap();
    let second = cached_for(&cache, "/workspace", "architecture").unwrap();
    assert!(Arc::ptr_eq(&first.model, &second.model));
    assert!(Arc::ptr_eq(&first.views, &second.views));
    assert!(cached_for(&cache, "/workspace", "docs").is_none());
    assert!(cached_for(&cache, "/other", "architecture").is_none());
}

#[test]
fn planning_uses_the_selected_model_and_rejects_unknown_roots() {
    let root = temp_root("planning-scope");
    std::fs::create_dir_all(root.join("one")).unwrap();
    std::fs::create_dir_all(root.join("two")).unwrap();
    std::fs::write(root.join("one/likec4.config.json"), r#"{"name":"one"}"#).unwrap();
    std::fs::write(root.join("one/model.c4"), "model { }").unwrap();
    std::fs::write(root.join("two/likec4.config.json"), r#"{"name":"two"}"#).unwrap();
    std::fs::write(root.join("two/model.c4"), "model { }").unwrap();
    let workspace = Workspace::new(root.to_str().unwrap()).unwrap();

    assert!(planning_model(&workspace, None).is_err());
    let scope = PlanningScope {
        model_root: "./two/".into(),
        include_ignored: false,
    };
    let model = planning_model(&workspace, Some(&scope)).unwrap();
    assert_eq!(model.root, "two");
    assert_eq!(model.sources.len(), 2);
    assert_eq!(model.digest.len(), 16);

    let missing = PlanningScope {
        model_root: "missing".into(),
        include_ignored: false,
    };
    let error = planning_model(&workspace, Some(&missing)).unwrap_err();
    assert!(error.contains("was not found"));
    assert!(error.contains("`one`"));

    std::fs::remove_dir_all(root).ok();
}

#[test]
fn validation_failures_keep_only_a_same_model_diagram_and_mark_it_stale() {
    let base = LoadBase {
        workspace: "/workspace".into(),
        root: "architecture".into(),
        sources: Vec::new(),
        digest: "digest".into(),
        warnings: Vec::new(),
    };
    let diagnostics = vec![Diagnostic {
        message: "Target not resolved".into(),
        file: Some("architecture/model.c4".into()),
        line: Some(7),
        column: Some(3),
    }];

    let stale = fallback_result(
        base,
        Some(cached_model("/workspace", "architecture")),
        diagnostics,
        Some("The LikeC4 model has errors.".into()),
    );
    assert!(stale.stale);
    assert!(stale.model.is_some());
    assert_eq!(stale.views[0].id, "index");
    assert_eq!(stale.diagnostics.len(), 1);

    let empty = fallback_result(
        LoadBase {
            workspace: "/workspace".into(),
            root: "architecture".into(),
            sources: Vec::new(),
            digest: "digest".into(),
            warnings: Vec::new(),
        },
        None,
        Vec::new(),
        Some("The LikeC4 compiler failed.".into()),
    );
    assert!(!empty.stale);
    assert!(empty.model.is_none());
}

fn test_state() -> Arc<crate::AppState> {
    Arc::new(crate::AppState {
        task_operations: Default::default(),
        exit: std::sync::Mutex::new(crate::app::shutdown::ExitState::Running),
        config: std::sync::Mutex::new(crate::AppConfig::default()),
        config_path: PathBuf::new(),
        config_write: std::sync::Mutex::new(()),
        windows: std::sync::Mutex::new(crate::WindowRegistry::default()),
        spill_root: PathBuf::new(),
        approvals: std::sync::Mutex::new(std::collections::HashMap::new()),
        chat: crate::chat::ChatState::in_memory(),
        command_allow_all: std::sync::Mutex::new(std::collections::HashSet::new()),
        terminal: std::sync::Mutex::new(std::collections::HashMap::new()),
        jobs: std::sync::Arc::new(crate::tools::jobs::JobRegistry::new()),
        architecture: std::sync::Mutex::new(ArchitectureCache::default()),
        ids: std::sync::atomic::AtomicU64::new(0),
    })
}

#[test]
fn a_newer_ticket_supersedes_and_cancels_the_previous_one() {
    let shared = test_state();
    let first = LoadTicket::new(shared.clone(), "/workspace".into()).unwrap();
    let first_cancel = first.cancel.clone();

    let second = LoadTicket::new(shared.clone(), "/workspace".into()).unwrap();

    assert!(first_cancel.load(Ordering::SeqCst));
    assert!(first.require_current().unwrap_err().contains("superseded"));
    second.require_current().unwrap();
    assert_eq!(second.generation, first.generation + 1);
}

#[test]
fn different_workspaces_load_without_cancelling_each_other() {
    let shared = test_state();
    let first = LoadTicket::new(shared.clone(), "/workspace-a".into()).unwrap();
    let first_cancel = first.cancel.clone();
    let second = LoadTicket::new(shared.clone(), "/workspace-b".into()).unwrap();

    assert!(!first_cancel.load(Ordering::SeqCst));
    first.require_current().unwrap();
    second.require_current().unwrap();
}

#[test]
fn dropping_an_old_ticket_keeps_the_newer_cancellation_slot() {
    let shared = test_state();
    let first = LoadTicket::new(shared.clone(), "/workspace".into()).unwrap();
    let second = LoadTicket::new(shared.clone(), "/workspace".into()).unwrap();
    let second_cancel = second.cancel.clone();

    drop(first);
    assert!(!second_cancel.load(Ordering::SeqCst));
    {
        let cache = shared.architecture.lock().unwrap();
        assert_eq!(cache.generation, second.generation);
        assert!(
            cache
                .loads
                .get("/workspace")
                .map(|slot| &slot.cancel)
                .is_some_and(|cancel| Arc::ptr_eq(cancel, &second_cancel))
        );
    }

    drop(second);
    assert!(shared.architecture.lock().unwrap().loads.is_empty());
}

#[test]
fn workspace_changes_invalidate_the_ticket_and_drop_the_cached_model() {
    let shared = test_state();
    shared.architecture.lock().unwrap().cached.insert(
        ("/workspace".into(), "architecture".into()),
        cached_model("/workspace", "architecture"),
    );
    let ticket = LoadTicket::new(shared.clone(), "/workspace".into()).unwrap();
    let cancel = ticket.cancel.clone();

    cancel_workspace(&shared, Path::new("/workspace"));

    assert!(cancel.load(Ordering::SeqCst));
    assert!(ticket.require_current().unwrap_err().contains("superseded"));
    {
        let cache = shared.architecture.lock().unwrap();
        assert!(cache.cached.is_empty());
        assert!(cache.loads.is_empty());
    }

    let newer = LoadTicket::new(shared.clone(), "/workspace".into()).unwrap();
    drop(ticket);
    let cache = shared.architecture.lock().unwrap();
    assert!(
        cache
            .loads
            .get("/workspace")
            .map(|slot| &slot.cancel)
            .is_some_and(|slot| Arc::ptr_eq(slot, &newer.cancel))
    );
}

#[test]
fn shutdown_cancels_in_flight_work_but_keeps_the_cached_model() {
    let shared = test_state();
    shared.architecture.lock().unwrap().cached.insert(
        ("/workspace".into(), "architecture".into()),
        cached_model("/workspace", "architecture"),
    );
    let ticket = LoadTicket::new(shared.clone(), "/workspace".into()).unwrap();
    let cancel = ticket.cancel.clone();

    cancel_all(&shared);

    assert!(cancel.load(Ordering::SeqCst));
    assert!(ticket.require_current().is_err());
    let cache = shared.architecture.lock().unwrap();
    assert!(!cache.cached.is_empty());
    assert!(cache.loads.is_empty());
}

#[test]
fn discovery_serializes_camel_case_and_null_fields() {
    let discovery = Discovery {
        workspace: "/workspace".into(),
        models: vec![ModelRoot {
            root: ".".into(),
            sources: vec!["model.c4".into()],
            config: None,
            unsupported_config: Some("likec4.config.ts".into()),
        }],
        default_path: DEFAULT_MODEL_PATH.into(),
        runtime: RuntimeStatus {
            ready: false,
            node: None,
            node_version: None,
            helper: None,
            message: "Node.js was not found.".into(),
        },
        warnings: vec!["warning".into()],
    };

    assert_eq!(
        serde_json::to_value(discovery).unwrap(),
        serde_json::json!({
            "workspace": "/workspace",
            "models": [{
                "root": ".",
                "sources": ["model.c4"],
                "config": null,
                "unsupportedConfig": "likec4.config.ts",
            }],
            "defaultPath": "architecture/model.c4",
            "runtime": {
                "ready": false,
                "node": null,
                "nodeVersion": null,
                "helper": null,
                "message": "Node.js was not found.",
            },
            "warnings": ["warning"],
        })
    );
}

#[test]
fn load_results_serialize_null_fields_and_cache_flags() {
    let empty = LoadResult {
        workspace: "/workspace".into(),
        root: ".".into(),
        sources: Vec::new(),
        views: Arc::default(),
        model: None,
        diagnostics: Vec::new(),
        stale: false,
        cached: false,
        source_digest: "digest".into(),
        error: Some("failed".into()),
        warnings: Vec::new(),
    };
    let value = serde_json::to_value(&empty).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 11);
    assert!(value["model"].is_null());
    assert_eq!(value["sourceDigest"], "digest");
    assert_eq!(value["stale"], false);
    assert_eq!(value["cached"], false);

    let cached = LoadResult {
        views: Arc::new(vec![ViewInfo {
            id: "index".into(),
            title: "Index".into(),
            kind: "element".into(),
        }]),
        model: Some(Arc::new(serde_json::json!({ "_stage": "layouted" }))),
        cached: true,
        error: None,
        ..empty
    };
    let value = serde_json::to_value(cached).unwrap();
    assert_eq!(value["cached"], true);
    assert_eq!(value["stale"], false);
    assert!(value["error"].is_null());
    assert_eq!(value["views"][0]["id"], "index");
    assert_eq!(value["model"]["_stage"], "layouted");

    let stale = fallback_result(
        LoadBase {
            workspace: "/workspace".into(),
            root: "architecture".into(),
            sources: Vec::new(),
            digest: "digest".into(),
            warnings: Vec::new(),
        },
        Some(cached_model("/workspace", "architecture")),
        vec![Diagnostic {
            message: "Target not resolved".into(),
            file: Some("architecture/model.c4".into()),
            line: Some(7),
            column: None,
        }],
        Some("The LikeC4 model has errors.".into()),
    );
    let value = serde_json::to_value(stale).unwrap();
    assert_eq!(value["cached"], false);
    assert_eq!(value["stale"], true);
    assert!(value["model"].is_object());
    assert_eq!(value["views"][0]["id"], "index");
    assert_eq!(value["diagnostics"][0]["file"], "architecture/model.c4");
    assert_eq!(value["diagnostics"][0]["column"], serde_json::Value::Null);
}

#[test]
fn caps_diagnostics() {
    let diagnostics = (0..MAX_DIAGNOSTICS + 10)
        .map(|index| Diagnostic {
            message: "x".repeat(MAX_DIAGNOSTIC_CHARS + 10),
            file: Some(format!("model-{index}.c4")),
            line: Some(index as u32),
            column: None,
        })
        .collect();
    let diagnostics = cap_diagnostics(diagnostics);
    assert_eq!(diagnostics.len(), MAX_DIAGNOSTICS);
    assert!(diagnostics[0].message.contains("[truncated]"));
}

#[tokio::test]
async fn compiles_cross_directory_references_without_a_root_file_or_config() {
    let node = find_node().expect("Node is required for the compiler integration test");
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../architecture-helper");
    let fixture = helper.join("test/fixtures/scattered");
    let workspace = Workspace::new(fixture.to_str().unwrap()).unwrap();
    let (models, _) = discover_models(&workspace, false).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].root, ".");
    assert_eq!(
        models[0].sources,
        vec!["docs/views.likec4", "services/api/model.c4", "web/model.c4"]
    );
    let (sources, _) = read_sources(&workspace, &models[0]).unwrap();
    let response = run_helper(
        &node,
        &helper,
        &serde_json::json!({ "version": 1, "sources": sources }),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(response.ok, "{:?}", response.error);
    assert_eq!(response.views[0].id, "index");
    let model = response.model.unwrap();
    assert!(model["elements"].get("api").is_some());
    assert!(model["elements"].get("web").is_some());
    assert_eq!(model["relations"].as_object().unwrap().len(), 1);
}

#[tokio::test]
async fn the_pinned_helper_compiles_the_multi_file_fixture() {
    let Some(node) = find_node() else {
        return;
    };
    let helper = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("architecture-helper");
    if !helper_ready(&helper) {
        return;
    }
    let fixture = helper.join("test/fixtures/valid");
    let workspace = Workspace::new(fixture.to_str().unwrap()).unwrap();
    let (models, _) = discover_models(&workspace, false).unwrap();
    let model = models
        .iter()
        .find(|model| model.root == "architecture")
        .unwrap();
    let (sources, infos) = read_sources(&workspace, model).unwrap();
    assert_eq!(infos.len(), 3);

    let response = run_helper(
        &node,
        &helper,
        &serde_json::json!({ "version": 1, "sources": sources }),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert!(response.ok);
    assert_eq!(
        response
            .views
            .iter()
            .map(|view| view.id.as_str())
            .collect::<Vec<_>>(),
        vec!["index", "containers"]
    );
    assert_eq!(response.model.unwrap()["_stage"], "layouted");
}
