use std::path::Path;

use serde::Serialize;

use super::{branch_exists, git, git_path, registered, root, worktrees_on_branch};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskMerge {
    pub(super) changed: bool,
    pub(super) updated_project: bool,
    pub(super) cleanup_warning: Option<String>,
}

pub(crate) async fn merge_task_branch(
    project: &Path,
    source: &str,
    target: &str,
    operation_id: &str,
    project_block: Option<&str>,
) -> Result<TaskMerge, String> {
    let project = root(project).await?;
    if source == target || !branch_exists(&project, target).await? {
        return Err("Choose a different existing local branch.".into());
    }
    if !branch_exists(&project, source).await? {
        return Err("The task branch no longer exists.".into());
    }
    let source = format!("refs/heads/{source}");
    let checkouts = worktrees_on_branch(&project, target).await?;
    match checkouts.as_slice() {
        [path] if crate::shared::paths::same_workspace(Path::new(path), &project) => {
            if let Some(reason) = project_block {
                return Err(reason.into());
            }
            let changed = merge_in_checkout(&project, &source, target).await?;
            return Ok(TaskMerge {
                changed,
                updated_project: changed,
                cleanup_warning: None,
            });
        }
        [] => {}
        _ => {
            return Err(format!(
                "Branch {target} is checked out in another worktree."
            ));
        }
    }

    let temporary = std::env::temp_dir()
        .canonicalize()
        .map_err(|error| format!("Could not locate the temporary directory: {error}"))?
        .join(format!(
            "oaklet-merge-{}-{operation_id}",
            std::process::id()
        ));
    let directory = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let directory = {
        use std::os::unix::fs::DirBuilderExt;
        let mut directory = directory;
        directory.mode(0o700);
        directory
    };
    directory
        .create(&temporary)
        .map_err(|error| format!("Could not allocate a temporary worktree: {error}"))?;
    let path = crate::shared::paths::display_path(&temporary);
    let merged = async {
        git(
            &project,
            &["worktree", "add", "--no-guess-remote", "--", &path, target],
        )
        .await?;
        merge_in_checkout(&temporary, &source, target).await
    }
    .await;
    let cleanup = async {
        if registered(&project, &temporary).await?.is_some() {
            git(&project, &["worktree", "remove", "--force", "--", &path]).await?;
        } else if temporary.is_dir() {
            std::fs::remove_dir(&temporary).map_err(|error| error.to_string())?;
        }
        Ok::<_, String>(())
    }
    .await;
    let cleanup_warning = cleanup
        .err()
        .map(|error| format!("Could not remove the temporary worktree at {path}. {error}"));
    match (merged, cleanup_warning) {
        (Ok(changed), cleanup_warning) => Ok(TaskMerge {
            changed,
            updated_project: false,
            cleanup_warning,
        }),
        (Err(error), Some(warning)) => Err(format!("{error}\n{warning}")),
        (Err(error), None) => Err(error),
    }
}

async fn merge_in_checkout(path: &Path, source: &str, target: &str) -> Result<bool, String> {
    let branch = format!("refs/heads/{target}");
    let head = git(path, &["symbolic-ref", "HEAD"]).await?;
    if head.lines().next() != Some(branch.as_str()) {
        return Err(format!("Branch {target} is no longer checked out here."));
    }
    let git_dir = git_path(path, &["rev-parse", "--absolute-git-dir"]).await?;
    if [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-apply",
        "rebase-merge",
        "sequencer",
        "BISECT_START",
    ]
    .iter()
    .any(|entry| git_dir.join(entry).exists())
    {
        return Err(format!(
            "Finish the Git operation on {target} before merging."
        ));
    }
    let status = git(
        path,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )
    .await?;
    if !status.is_empty() {
        return Err(format!(
            "Commit or stash the changes on {target} before merging."
        ));
    }

    let before = git(path, &["rev-parse", "HEAD"]).await?;
    if let Err(error) = git(
        path,
        &[
            "-c",
            "submodule.recurse=false",
            "-c",
            "rerere.enabled=false",
            "merge",
            "--commit",
            "--no-squash",
            "--no-edit",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--",
            source,
        ],
    )
    .await
    {
        if !git_dir.join("MERGE_HEAD").exists() {
            return Err(error);
        }
        let conflicts = git(path, &["diff", "--name-only", "--diff-filter=U"])
            .await
            .unwrap_or_default();
        git(path, &["merge", "--abort"]).await.map_err(|abort| {
            format!(
                "Merge failed on {target}. Git could not abort it at {}.\n{error}\n{abort}",
                path.display()
            )
        })?;
        if !conflicts.is_empty() {
            return Err(format!(
                "Merge into {target} was aborted because of conflicts in:\n{}",
                conflicts.trim_end()
            ));
        }
        return Err(error);
    }
    Ok(before != git(path, &["rev-parse", "HEAD"]).await?)
}
