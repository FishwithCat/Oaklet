use super::*;
use crate::store::{NewTask, PlanDetails, PlanStep, TaskStatus};
use crate::tools::{CancelHandle, test_support::temp_root};

fn task_plan() -> PlanDetails {
    PlanDetails {
        objective: "Keep a task worktree safe.".into(),
        changes: String::new(),
        steps: vec![PlanStep {
            title: "Guard the worktree".into(),
            outcome: "The chat cannot delete it.".into(),
            files: Vec::new(),
            components: Vec::new(),
            depends_on: Vec::new(),
            verification: "cargo test".into(),
        }],
        risks: Vec::new(),
        questions: Vec::new(),
    }
}

async fn init_repository(source: &Path) {
    git(source, &["init", "-b", "main"]).await.unwrap();
    std::fs::write(source.join("tracked"), "committed").unwrap();
    git(source, &["add", "tracked"]).await.unwrap();
    git(
        source,
        &[
            "-c",
            "user.name=Oaklet",
            "-c",
            "user.email=oaklet@example.test",
            "commit",
            "-m",
            "Initial",
        ],
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn merges_into_checked_out_and_idle_local_branches() {
    let project = temp_root("task-merge");
    init_repository(&project).await;
    git(&project, &["config", "user.name", "Oaklet"])
        .await
        .unwrap();
    git(&project, &["config", "user.email", "oaklet@example.test"])
        .await
        .unwrap();
    git(&project, &["switch", "-c", "release"]).await.unwrap();
    std::fs::write(project.join("release"), "release change").unwrap();
    crate::workspace::git::commit_all(&project, "Release change").unwrap();
    let release = git(&project, &["rev-parse", "HEAD"]).await.unwrap();
    git(&project, &["switch", "main"]).await.unwrap();

    let (_handle, cancel) = CancelHandle::new();
    let task = create(
        &project,
        WorktreeRequest::default(),
        "task",
        &cancel,
        |_| {},
    )
    .await
    .unwrap();
    let task_path = Path::new(&task.path);
    std::fs::write(task_path.join("task"), "task change").unwrap();
    let task_tip = crate::workspace::git::commit_all(task_path, "Task change")
        .unwrap()
        .unwrap();

    let listing_before = git(&project, &["worktree", "list", "--porcelain"])
        .await
        .unwrap();
    let result = merge_task_branch(
        &project,
        "task",
        "release",
        "test-release",
        Some("Unsaved editor"),
    )
    .await
    .unwrap();
    assert!(result.changed);
    assert!(!result.updated_project);
    assert_eq!(result.cleanup_warning, None);
    assert_eq!(
        git(&project, &["branch", "--show-current"])
            .await
            .unwrap()
            .trim(),
        "main"
    );
    assert!(!project.join("task").exists());
    assert_eq!(
        git(&project, &["worktree", "list", "--porcelain"])
            .await
            .unwrap(),
        listing_before
    );
    let parents = git(&project, &["show", "-s", "--format=%P", "release"])
        .await
        .unwrap();
    assert_eq!(
        parents.split_whitespace().collect::<Vec<_>>(),
        [release.trim(), &task_tip]
    );

    let result = merge_task_branch(&project, "task", "main", "test-main", None)
        .await
        .unwrap();
    assert!(result.updated_project);
    assert_eq!(
        std::fs::read_to_string(project.join("task")).unwrap(),
        "task change"
    );
    let retry = merge_task_branch(&project, "task", "main", "test-main", None)
        .await
        .unwrap();
    assert!(!retry.changed);
    std::fs::remove_dir_all(project).unwrap();
}

#[tokio::test]
async fn blocks_dirty_targets_and_aborts_merge_conflicts() {
    let project = temp_root("task-merge-conflict");
    init_repository(&project).await;
    git(&project, &["config", "user.name", "Oaklet"])
        .await
        .unwrap();
    git(&project, &["config", "user.email", "oaklet@example.test"])
        .await
        .unwrap();
    git(&project, &["switch", "-c", "task"]).await.unwrap();
    std::fs::write(project.join("tracked"), "task change").unwrap();
    crate::workspace::git::commit_all(&project, "Task change").unwrap();
    git(&project, &["switch", "main"]).await.unwrap();

    std::fs::write(project.join("tracked"), "main change").unwrap();
    let dirty = merge_task_branch(&project, "task", "main", "test-dirty", None).await;
    assert!(dirty.unwrap_err().contains("Commit or stash"));
    assert_eq!(
        std::fs::read_to_string(project.join("tracked")).unwrap(),
        "main change"
    );
    let main = crate::workspace::git::commit_all(&project, "Main change")
        .unwrap()
        .unwrap();
    let conflict = merge_task_branch(&project, "task", "main", "test-conflict", None).await;
    assert!(
        conflict
            .unwrap_err()
            .contains("aborted because of conflicts in:\ntracked")
    );
    assert_eq!(
        git(&project, &["rev-parse", "HEAD"]).await.unwrap().trim(),
        main
    );
    assert!(
        crate::workspace::git::status_porcelain(&project)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        std::fs::read_to_string(project.join("tracked")).unwrap(),
        "main change"
    );
    assert!(!project.join(".git/MERGE_HEAD").exists());
    std::fs::remove_dir_all(project).unwrap();
}

#[tokio::test]
async fn creates_a_worktree_from_a_directory_below_the_repository_root() {
    let source = temp_root("session-worktree-nested");
    init_repository(&source).await;
    let nested = source.join("packages/app");
    std::fs::create_dir_all(&nested).unwrap();
    let (_handle, cancel) = CancelHandle::new();
    let entry = create(
        &nested,
        WorktreeRequest {
            name: Some("feature/nested".into()),
            from: None,
        },
        "",
        &cancel,
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        Path::new(&entry.path),
        source.join(".agents/worktrees/feature/nested")
    );
    assert_eq!(entry.source, text(&source).unwrap());
    assert_eq!(
        std::fs::read_to_string(Path::new(&entry.path).join("tracked")).unwrap(),
        "committed"
    );
    assert_eq!(
        enter(&nested, "feature/nested")
            .await
            .unwrap()
            .unwrap()
            .path,
        entry.path
    );
    std::fs::remove_dir_all(&source).unwrap();
}

#[tokio::test]
async fn refuses_a_shared_git_directory_outside_the_checkout() {
    let source = temp_root("session-worktree-separate");
    init_repository(&source).await;
    let metadata_parent = temp_root("session-worktree-metadata");
    let metadata = metadata_parent.join("git");
    let detached = temp_root("session-worktree-detached");
    let (_handle, cancel) = CancelHandle::new();
    git(
        &detached,
        &[
            "clone",
            "--separate-git-dir",
            text(&metadata).unwrap(),
            text(&source).unwrap(),
            "clone",
        ],
    )
    .await
    .unwrap();
    let clone = detached.join("clone");
    let error = create(
        &clone,
        WorktreeRequest {
            name: Some("feature/separate".into()),
            from: None,
        },
        "",
        &cancel,
        |_| {},
    )
    .await
    .unwrap_err();
    assert!(error.contains("shared Git directory"), "{error}");
    std::fs::remove_dir_all(&source).unwrap();
    std::fs::remove_dir_all(&metadata_parent).unwrap();
    std::fs::remove_dir_all(&detached).unwrap();
}

#[tokio::test]
async fn keeps_the_source_intact_and_restores_the_original_checkout() {
    let source = temp_root("session-worktree");
    init_repository(&source).await;
    std::fs::write(source.join("tracked"), "dirty").unwrap();
    std::fs::write(source.join("untracked"), "only in the source").unwrap();
    let (_handle, cancel) = CancelHandle::new();
    let request = WorktreeRequest {
        name: Some("feature/login".into()),
        from: None,
    };
    let entry = create(&source, request.clone(), "", &cancel, |_| {})
        .await
        .unwrap();
    let target = Path::new(&entry.path);
    assert_eq!(target, source.join(".agents/worktrees/feature/login"));
    assert_eq!(
        std::fs::read_to_string(target.join("tracked")).unwrap(),
        "committed"
    );
    assert_eq!(
        std::fs::read_to_string(source.join("tracked")).unwrap(),
        "dirty"
    );
    assert!(!target.join("untracked").exists());
    assert_eq!(head(&source).await.unwrap().branch.as_deref(), Some("main"));
    assert_eq!(
        head(target).await.unwrap().branch.as_deref(),
        Some("feature/login")
    );
    assert_eq!(
        enter(&source, "feature/login").await.unwrap().unwrap().path,
        entry.path
    );
    assert!(enter(&source, "../feature/login").await.is_err());
    let conflict = create(&source, request, "", &cancel, |_| {})
        .await
        .unwrap_err();
    assert!(conflict.contains("Branch already exists"));

    std::fs::remove_dir_all(target).unwrap();
    assert!(!restore(&entry, &cancel, |_| {}).await.unwrap());
    assert_eq!(
        std::fs::read_to_string(target.join("tracked")).unwrap(),
        "committed"
    );

    let store = Store::in_memory().unwrap();
    std::fs::write(target.join("untracked"), "keep this").unwrap();
    assert!(!cleanup(&store, &entry).await.unwrap());
    std::fs::remove_file(target.join("untracked")).unwrap();

    let workspace = text(&source).unwrap().to_owned();
    let task = store
        .create_task(NewTask {
            id: "task".into(),
            workspace: workspace.clone(),
            source_session_id: None,
            title: "Ship the queue".into(),
            plan: task_plan(),
            created_at: 1,
        })
        .unwrap();
    store.claim_task(&workspace, &task.id, 2).unwrap();
    store
        .attach_task_worktree(&task.id, &entry.path, entry.branch.as_deref(), 3)
        .unwrap();
    assert!(
        !cleanup(&store, &entry).await.unwrap(),
        "a task reference keeps the worktree"
    );
    store
        .restore_task(&task.id, TaskStatus::Ready, None, 4)
        .unwrap();
    store.remove_task(&workspace, &task.id).unwrap();
    assert!(cleanup(&store, &entry).await.unwrap());
    assert!(branch_exists(&source, "feature/login").await.unwrap());

    git(&source, &["branch", "-D", "feature/login"])
        .await
        .unwrap();
    assert!(restore(&entry, &cancel, |_| {}).await.unwrap());
    assert_eq!(
        head(target).await.unwrap().branch.as_deref(),
        Some("feature/login")
    );
    std::fs::remove_dir_all(source).unwrap();
}

#[tokio::test]
async fn removes_a_task_worktree_and_branch_but_requires_force_when_dirty() {
    let source = temp_root("task-remove-worktree");
    init_repository(&source).await;
    let store = Store::in_memory().unwrap();
    let workspace = text(&source).unwrap().to_owned();
    let (_handle, cancel) = CancelHandle::new();
    let entry = create(
        &source,
        WorktreeRequest {
            name: Some("feature/task".into()),
            from: None,
        },
        "",
        &cancel,
        |_| {},
    )
    .await
    .unwrap();
    let task = store
        .create_task(NewTask {
            id: "task".into(),
            workspace: workspace.clone(),
            source_session_id: None,
            title: "Ship the queue".into(),
            plan: task_plan(),
            created_at: 1,
        })
        .unwrap();
    store.claim_task(&workspace, &task.id, 2).unwrap();
    store
        .attach_task_worktree(&task.id, &entry.path, entry.branch.as_deref(), 3)
        .unwrap();
    store
        .create_task_card_session("card", &workspace, 4)
        .unwrap();
    store.claim_step(&task.id, 1, 5).unwrap();
    store.set_step_session(&task.id, 1, "card").unwrap();
    let target = Path::new(&entry.path);

    std::fs::write(target.join("untracked"), "keep this").unwrap();
    let error = remove_task_worktree(
        &store,
        &source,
        Some(target),
        entry.branch.as_deref(),
        &task.id,
        &["card".to_string()],
        false,
    )
    .await
    .unwrap_err();
    assert!(error.starts_with(TASK_WORKTREE_DIRTY), "{error}");
    assert!(target.is_dir());
    assert!(branch_exists(&source, "feature/task").await.unwrap());
    assert!(store.task(&workspace, &task.id).unwrap().is_some());
    assert!(store.session_kind("card").unwrap().is_some());

    remove_task_worktree(
        &store,
        &source,
        Some(target),
        entry.branch.as_deref(),
        &task.id,
        &["card".to_string()],
        true,
    )
    .await
    .unwrap();
    assert!(!target.exists());
    assert!(!branch_exists(&source, "feature/task").await.unwrap());

    remove_task_worktree(
        &store,
        &source,
        Some(target),
        entry.branch.as_deref(),
        &task.id,
        &["card".to_string()],
        false,
    )
    .await
    .unwrap();
    std::fs::remove_dir_all(source).unwrap();
}

#[tokio::test]
async fn keeps_a_task_worktree_when_its_branch_is_checked_out_elsewhere() {
    let source = temp_root("task-remove-branch");
    init_repository(&source).await;
    let store = Store::in_memory().unwrap();
    let workspace = text(&source).unwrap().to_owned();
    let (_handle, cancel) = CancelHandle::new();
    let entry = create(
        &source,
        WorktreeRequest {
            name: Some("feature/occupied".into()),
            from: None,
        },
        "",
        &cancel,
        |_| {},
    )
    .await
    .unwrap();

    let task = store
        .create_task(NewTask {
            id: "task".into(),
            workspace: workspace.clone(),
            source_session_id: None,
            title: "Ship the queue".into(),
            plan: task_plan(),
            created_at: 1,
        })
        .unwrap();
    store.claim_task(&workspace, &task.id, 2).unwrap();
    let other = source.join(".agents/worktrees/other");
    store
        .attach_task_worktree(
            &task.id,
            &other.to_string_lossy(),
            Some("feature/occupied"),
            3,
        )
        .unwrap();
    store
        .restore_task(&task.id, TaskStatus::Paused, None, 4)
        .unwrap();

    let error = remove_task_worktree(
        &store,
        &source,
        Some(&other),
        Some("feature/occupied"),
        &task.id,
        &[],
        false,
    )
    .await
    .unwrap_err();
    assert!(error.contains("another worktree"), "{error}");
    assert!(Path::new(&entry.path).is_dir());
    assert!(store.task(&workspace, &task.id).unwrap().is_some());

    let error = remove_task_worktree(&store, &source, None, Some("main"), &task.id, &[], false)
        .await
        .unwrap_err();
    assert!(error.contains("project"), "{error}");
    assert!(branch_exists(&source, "main").await.unwrap());
    std::fs::remove_dir_all(source).unwrap();
}
