//! Repository identity shared by every worktree checkout.
//!
//! Facts and tool deny lists key on the Git common directory, not the current
//! checkout path, so a worktree does not fragment the same repository.

use std::path::Path;
use std::process::Command;

/// Canonical Git common directory, or the canonical workspace directory when
/// the workspace is not a Git checkout.
pub(crate) fn repo_key(workspace: &Path) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output();
    let from_git = output
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|path| !path.is_empty())
        .and_then(|path| std::fs::canonicalize(path).ok());
    from_git
        .or_else(|| std::fs::canonicalize(workspace).ok())
        .unwrap_or_else(|| workspace.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::repo_key;

    #[test]
    fn falls_back_to_the_canonical_workspace_outside_git() {
        let root = crate::tools::test_support::temp_root("economizer-repo");
        let key = repo_key(&root);
        assert_eq!(
            key,
            std::fs::canonicalize(&root)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        );
        std::fs::remove_dir_all(root).ok();
    }
}
