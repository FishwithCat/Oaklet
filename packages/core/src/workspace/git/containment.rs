use std::collections::HashMap;
use std::path::Path;

use super::{other_worktree_branches, run_git};

/// Local branches whose tip already contains each source branch.
///
/// A fast-forward merge leaves the two tips equal, so containment is the only
/// reliable signal. Branches checked out in other worktrees are dropped: Oaklet
/// gives every chat its own branch, and those branches inherit the task's
/// commits without being merge targets.
pub(crate) fn merged_branches(
    workspace: &Path,
    sources: &[String],
) -> HashMap<String, Vec<String>> {
    if sources.is_empty() {
        return HashMap::new();
    }
    // One bounded snapshot. Changes in tips or checkout occupancy invalidate it.
    struct Snapshot {
        workspace: std::path::PathBuf,
        refs: String,
        occupied: Vec<String>,
        merged: HashMap<String, Vec<String>>,
    }
    static LAST: std::sync::Mutex<Option<Snapshot>> = std::sync::Mutex::new(None);
    let Ok(refs) = run_git(
        workspace,
        &[
            "for-each-ref",
            "--format=%(objectname) %(refname:lstrip=2)",
            "refs/heads/",
        ],
    ) else {
        return HashMap::new();
    };
    let occupied = other_worktree_branches(workspace);
    if let Some(snapshot) = LAST.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && snapshot.workspace == workspace
        && snapshot.refs == refs
        && snapshot.occupied == occupied
        && sources.iter().all(|s| snapshot.merged.contains_key(s))
    {
        return sources
            .iter()
            .map(|s| (s.clone(), snapshot.merged[s].clone()))
            .collect();
    }
    let targets: Vec<_> = refs
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, name)| name))
        .filter(|name| !occupied.iter().any(|b| b == name))
        .collect();
    let mut merged: HashMap<String, Vec<String>> =
        sources.iter().map(|s| (s.clone(), Vec::new())).collect();
    // Most task branches are occupied. Query from the smaller side of the relation.
    let inverse = targets.len() < sources.len();
    let branches = if inverse {
        targets
    } else {
        sources.iter().map(String::as_str).collect()
    };
    let mut complete = true;
    for branch in branches {
        let Ok(output) = run_git(
            workspace,
            &[
                "for-each-ref",
                if inverse { "--merged" } else { "--contains" },
                &format!("refs/heads/{branch}"),
                "--format=%(refname:lstrip=2)",
                "refs/heads/",
            ],
        ) else {
            complete = false;
            continue;
        };
        for other in output.lines().filter(|name| *name != branch) {
            let (source, target) = if inverse {
                (other, branch)
            } else {
                (branch, other)
            };
            if let Some(list) = merged.get_mut(source)
                && (inverse || !occupied.iter().any(|b| b == target))
            {
                list.push(target.to_owned());
            }
        }
    }
    if complete {
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Snapshot {
            workspace: workspace.into(),
            refs,
            occupied,
            merged: merged.clone(),
        });
    }
    merged
}
