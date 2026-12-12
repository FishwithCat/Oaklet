use super::{parse_branches, parse_log, parse_refs, parse_status, valid_hash, valid_relative_path};

#[test]
fn merge_targets_prefer_the_remote_default_and_exclude_occupied_branches() {
    let project = crate::tools::test_support::temp_root("git-merge-targets");
    super::run_git(&project, &["init", "-b", "main"]).unwrap();
    std::fs::write(project.join("tracked"), "initial").unwrap();
    super::run_git(&project, &["config", "user.name", "Oaklet"]).unwrap();
    super::run_git(&project, &["config", "user.email", "oaklet@example.test"]).unwrap();
    super::commit_all(&project, "Initial").unwrap();
    for branch in ["release", "task", "occupied"] {
        super::run_git(&project, &["branch", branch]).unwrap();
    }
    let checkout = project.join("other checkout 项目");
    super::run_git(
        &project,
        &[
            "worktree",
            "add",
            "--",
            checkout.to_str().unwrap(),
            "occupied",
        ],
    )
    .unwrap();
    let targets = super::merge_targets(&project, "task").unwrap();
    assert_eq!(targets.branches, ["main", "release"]);
    assert_eq!(targets.default_branch.as_deref(), Some("main"));

    super::run_git(
        &project,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/release",
        ],
    )
    .unwrap();
    let targets = super::merge_targets(&project, "task").unwrap();
    assert_eq!(targets.default_branch.as_deref(), Some("release"));
    std::fs::remove_dir_all(project).unwrap();
}

#[test]
fn merged_branches_report_every_target_and_skip_chat_worktrees() {
    let project = crate::tools::test_support::temp_root("git-branches-containing");
    let containing = |source: &str| {
        super::merged_branches(&project, &[source.to_string()])
            .remove(source)
            .unwrap_or_default()
    };
    super::run_git(&project, &["init", "-b", "main"]).unwrap();
    super::run_git(&project, &["config", "user.name", "Oaklet"]).unwrap();
    super::run_git(&project, &["config", "user.email", "oaklet@example.test"]).unwrap();
    std::fs::write(project.join("tracked"), "initial").unwrap();
    super::commit_all(&project, "Initial").unwrap();
    super::run_git(&project, &["branch", "release"]).unwrap();
    super::run_git(&project, &["branch", "task"]).unwrap();
    super::run_git(&project, &["switch", "task"]).unwrap();
    std::fs::write(project.join("task.txt"), "task\n").unwrap();
    super::commit_all(&project, "Task work").unwrap();
    assert!(containing("task").is_empty());

    super::run_git(&project, &["switch", "main"]).unwrap();
    super::run_git(&project, &["merge", "--ff-only", "task"]).unwrap();
    assert_eq!(containing("task"), ["main"]);

    super::run_git(&project, &["branch", "chat"]).unwrap();
    let checkout = project.join("chat checkout");
    super::run_git(
        &project,
        &["worktree", "add", "--", checkout.to_str().unwrap(), "chat"],
    )
    .unwrap();
    assert_eq!(containing("task"), ["main"]);

    super::run_git(&project, &["switch", "release"]).unwrap();
    super::run_git(&project, &["merge", "--ff-only", "task"]).unwrap();
    assert_eq!(containing("task"), ["main", "release"]);
    let sources = ["main", "release", "task", "chat"].map(str::to_owned);
    let batch = super::merged_branches(&project, &sources);
    assert_eq!(batch["task"], ["main", "release"]);
    assert_eq!(batch["main"], ["release", "task"]);
    assert_eq!(super::merged_branches(&project, &sources), batch);
    std::fs::remove_dir_all(project).unwrap();
}

#[test]
fn branch_metadata_and_recent_commits_are_loaded_separately() {
    let root = crate::tools::test_support::temp_root("git-history");
    super::run_git(&root, &["init", "-b", "main"]).unwrap();
    assert!(super::recent_commits(&root).unwrap().is_empty());
    super::run_git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Initial",
        ],
    )
    .unwrap();
    super::run_git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]).unwrap();
    let metadata = super::branches(&root).unwrap();
    assert_eq!(metadata.branch, "main");
    assert_eq!(metadata.branches, ["main"]);
    let history = super::recent_commits(&root).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].subject, "Initial");
    assert_eq!(history[0].refs, ["main", "origin/main"]);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn hides_branches_checked_out_by_another_worktree() {
    let root = crate::tools::test_support::temp_root("git-worktrees");
    super::run_git(&root, &["init", "-b", "main"]).unwrap();
    super::run_git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Initial",
        ],
    )
    .unwrap();
    let checkout = root.join("feature");
    super::run_git(
        &root,
        &[
            "worktree",
            "add",
            "-b",
            "feature",
            checkout.to_str().unwrap(),
        ],
    )
    .unwrap();

    let project = super::branches(&root).unwrap();
    assert_eq!(project.branches, ["main"]);

    let worktree = super::branches(&checkout).unwrap();
    assert_eq!(worktree.branch, "feature");
    assert_eq!(worktree.branches, ["feature"]);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn patch_preview_is_bounded_and_preserves_git_errors() {
    let root = crate::tools::test_support::temp_root("patch-limit");
    std::fs::write(root.join("small.txt"), "hello\n").unwrap();
    let args = ["diff", "--no-index", "--", super::NULL_DEVICE, "small.txt"];
    let patch = super::run_patch(&root, &args, true).unwrap();
    assert!(patch.contains("+hello"));
    assert!(super::run_patch(&root, &args, false).is_err());
    std::fs::write(
        root.join("large.txt"),
        "line\n".repeat(super::MAX_PATCH_BYTES / 5),
    )
    .unwrap();
    let error = super::run_patch(
        &root,
        &["diff", "--no-index", "--", super::NULL_DEVICE, "large.txt"],
        true,
    )
    .unwrap_err();
    assert!(error.contains("preview limit"));
    assert!(super::run_patch(&root, &["show", "invalid-ref"], false).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parses_commits_and_multiline_bodies() {
    let output = "abc123\u{1f}abc\u{1f}Ada\u{1f}ada@example.com\u{1f}2026-01-02T03:04:05+00:00\u{1f}Add git view\u{1f}HEAD -> main, origin/main, origin/HEAD, tag: v1.0.0\u{1f}First line\n\nSecond line\n\u{1e}
 def456\u{1f}def\u{1f}Lin\u{1f}lin@example.com\u{1f}2026-01-01T00:00:00+00:00\u{1f}Initial commit\u{1f}\u{1f}\u{1e}";

    let commits = parse_log(output);
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].hash, "abc123");
    assert_eq!(commits[0].short_hash, "abc");
    assert_eq!(commits[0].author, "Ada");
    assert_eq!(commits[0].email, "ada@example.com");
    assert_eq!(commits[0].subject, "Add git view");
    assert_eq!(commits[0].refs, ["main", "origin/main"]);
    assert_eq!(commits[0].body, "First line\n\nSecond line");
    assert_eq!(commits[1].subject, "Initial commit");
    assert!(commits[1].refs.is_empty());
    assert_eq!(commits[1].body, "");
}

#[test]
fn parses_only_branch_refs() {
    assert_eq!(
        parse_refs("HEAD -> main, origin/main, origin/HEAD, tag: v0.2.1"),
        ["main", "origin/main"]
    );
    assert_eq!(parse_refs("feature/nested"), ["feature/nested"]);
    assert!(parse_refs("").is_empty());
}

#[test]
fn accepts_only_hex_commit_hashes() {
    assert!(valid_hash("abc123"));
    assert!(!valid_hash(""));
    assert!(!valid_hash("abc"));
    assert!(!valid_hash("--help"));
    assert!(!valid_hash(&"a".repeat(65)));
}

#[test]
fn parses_working_tree_status() {
    let output = " M src/a.ts\0?? notes.md\0A  src/new.ts\0R  src/new-name.ts\0src/old-name.ts\0";
    let changes = parse_status(output, "");

    assert_eq!(changes.len(), 4);
    assert_eq!(changes[0].path, "src/a.ts");
    assert_eq!(changes[0].status, "modified");
    assert!(changes[0].unstaged);
    assert_eq!(changes[1].path, "notes.md");
    assert_eq!(changes[1].status, "untracked");
    assert!(!changes[1].unstaged);
    assert_eq!(changes[2].status, "added");
    assert!(!changes[2].unstaged);
    assert_eq!(changes[3].path, "src/new-name.ts");
    assert_eq!(changes[3].status, "renamed");
    assert!(!changes[3].unstaged);
}

#[test]
fn subdirectory_changes_and_diffs_use_workspace_relative_paths() {
    let root = crate::tools::test_support::temp_root("git-subdirectory");
    let workspace = root.join("sub space/子目录");
    std::fs::create_dir_all(&workspace).unwrap();
    for path in ["tracked.txt", "deleted.txt", "old.txt", "move-out.txt"] {
        std::fs::write(workspace.join(path), format!("before {path}\n")).unwrap();
    }
    std::fs::write(root.join("outside.txt"), "outside\n").unwrap();
    std::fs::write(root.join("move-in.txt"), "incoming\n").unwrap();
    super::run_git(&root, &["init", "-b", "main"]).unwrap();
    super::run_git(&root, &["add", "."]).unwrap();
    super::run_git(
        &root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            "Fixture",
        ],
    )
    .unwrap();
    std::fs::write(workspace.join("tracked.txt"), "after\n").unwrap();
    std::fs::remove_file(workspace.join("deleted.txt")).unwrap();
    super::run_git(&workspace, &["mv", "old.txt", "new.txt"]).unwrap();
    super::run_git(&workspace, &["mv", "move-out.txt", "../../moved.txt"]).unwrap();
    super::run_git(&workspace, &["mv", "../../move-in.txt", "move-in.txt"]).unwrap();
    std::fs::write(workspace.join("untracked.txt"), "inside\n").unwrap();
    std::fs::write(root.join("outside.txt"), "external change\n").unwrap();
    let changes = super::changes(&workspace).unwrap();
    let paths: std::collections::BTreeSet<_> =
        changes.iter().map(|change| change.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "tracked.txt",
            "deleted.txt",
            "new.txt",
            "move-out.txt",
            "move-in.txt",
            "untracked.txt"
        ]
        .into_iter()
        .collect()
    );
    assert!(
        super::diff(&workspace, "tracked.txt")
            .unwrap()
            .contains("+after")
    );
    assert!(
        super::diff(&workspace, "untracked.txt")
            .unwrap()
            .contains("+inside")
    );
    assert!(
        super::diff(&workspace, "deleted.txt")
            .unwrap()
            .contains("-before deleted.txt")
    );
    assert!(
        super::diff(&workspace, "move-out.txt")
            .unwrap()
            .contains("-before move-out.txt")
    );
    assert!(
        super::diff(&workspace, "move-in.txt")
            .unwrap()
            .contains("+incoming")
    );
    assert!(
        super::diff(&workspace, "new.txt")
            .unwrap()
            .contains("+before old.txt")
    );
    assert!(
        super::diff(&workspace, "tracked.txt")
            .unwrap()
            .starts_with("diff --git a/tracked.txt b/tracked.txt")
    );
    #[cfg(unix)]
    {
        std::fs::write(workspace.join(":(top)outside.txt"), "literal filename\n").unwrap();
        assert!(
            super::diff(&workspace, ":(top)outside.txt")
                .unwrap()
                .contains("+literal filename")
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn untracked_files_in_a_subdirectory_need_no_head() {
    let root = crate::tools::test_support::temp_root("git-subdirectory-no-head");
    let workspace = root.join("sub");
    std::fs::create_dir(&workspace).unwrap();
    super::run_git(&root, &["init"]).unwrap();
    std::fs::write(workspace.join("new.txt"), "new file\n").unwrap();
    std::fs::write(root.join("outside.txt"), "outside\n").unwrap();
    let changes = super::changes(&workspace).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].path, "new.txt");
    assert!(!super::branches(&workspace).unwrap().has_tracked_changes);
    assert!(
        super::diff(&workspace, &changes[0].path)
            .unwrap()
            .contains("+new file")
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn branch_metadata_reports_tracked_changes_outside_the_workspace() {
    let root = crate::tools::test_support::temp_root("git-branch-outside-changes");
    let workspace = root.join("sub");
    std::fs::create_dir(&workspace).unwrap();
    super::run_git(&root, &["init"]).unwrap();
    std::fs::write(root.join("outside.txt"), "staged outside workspace\n").unwrap();
    super::run_git(&root, &["add", "outside.txt"]).unwrap();
    assert!(super::changes(&workspace).unwrap().is_empty());
    assert!(super::branches(&workspace).unwrap().has_tracked_changes);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn accepts_only_workspace_relative_paths() {
    assert!(valid_relative_path("src/a.ts"));
    assert!(valid_relative_path("name with spaces.md"));
    assert!(!valid_relative_path(""));
    assert!(!valid_relative_path("/etc/passwd"));
    assert!(!valid_relative_path("../outside"));
    assert!(!valid_relative_path("src/../../outside"));
    assert!(!valid_relative_path("."));
}

#[test]
fn parses_local_branches() {
    assert_eq!(
        parse_branches("feature/branch-switcher\nmain\n\n"),
        ["feature/branch-switcher", "main"]
    );
}

#[test]
fn commits_all_changes_once_and_skips_an_unchanged_worktree() {
    let root = crate::tools::test_support::temp_root("git-commit-all");
    super::run_git(&root, &["init", "-b", "main"]).unwrap();
    super::run_git(&root, &["config", "user.name", "Test"]).unwrap();
    super::run_git(&root, &["config", "user.email", "test@example.com"]).unwrap();

    // Nothing tracked or untracked yet: no empty commit is created.
    assert_eq!(super::commit_all(&root, "Initial").unwrap(), None);
    let count: i64 = super::run_git(&root, &["rev-list", "--count", "--all"])
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(count, 0);

    std::fs::write(root.join("tracked.txt"), "one\n").unwrap();
    std::fs::create_dir(root.join("nested")).unwrap();
    std::fs::write(root.join("nested/untracked.txt"), "two\n").unwrap();
    let sha = super::commit_all(&root, "oaklet: task - step 1/2: add files")
        .unwrap()
        .expect("changes were committed");
    assert_eq!(sha.len(), 40);
    assert_eq!(
        super::run_git(&root, &["show", "-s", "--format=%s", "HEAD"])
            .unwrap()
            .trim(),
        "oaklet: task - step 1/2: add files"
    );
    assert_eq!(
        super::run_git(&root, &["status", "--porcelain"]).unwrap(),
        ""
    );

    assert_eq!(super::commit_all(&root, "No changes").unwrap(), None);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn commit_diff_handles_the_root_commit_and_a_normal_commit() {
    let root = crate::tools::test_support::temp_root("git-commit-diff");
    super::run_git(&root, &["init", "-b", "main"]).unwrap();
    super::run_git(&root, &["config", "user.name", "Test"]).unwrap();
    super::run_git(&root, &["config", "user.email", "test@example.com"]).unwrap();

    std::fs::write(root.join("first.txt"), "one\n").unwrap();
    let first = super::commit_all(&root, "First").unwrap().unwrap();
    let diff = super::diff_commit(&root, &first).unwrap();
    assert!(!diff.truncated);
    assert!(diff.patch.contains("first.txt"), "{}", diff.patch);
    assert!(diff.patch.contains("+one"), "{}", diff.patch);

    std::fs::write(root.join("second.txt"), "two\n").unwrap();
    let second = super::commit_all(&root, "Second").unwrap().unwrap();
    let diff = super::diff_commit(&root, &second).unwrap();
    assert!(!diff.truncated);
    assert!(diff.patch.contains("second.txt"), "{}", diff.patch);
    assert!(diff.patch.contains("+two"), "{}", diff.patch);
    assert!(!diff.patch.contains("first.txt"), "{}", diff.patch);

    std::fs::write(root.join("large.txt"), "line\n".repeat(250 * 1024 / 5)).unwrap();
    let large = super::commit_all(&root, "Large").unwrap().unwrap();
    let diff = super::diff_commit(&root, &large).unwrap();
    assert!(diff.truncated);
    assert!(diff.patch.len() <= super::MAX_COMMIT_PATCH_BYTES);

    assert!(super::diff_commit(&root, "not-a-hash").is_err());
    std::fs::remove_dir_all(root).unwrap();
}
