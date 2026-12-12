use std::io::Read;
use std::path::{Component, Path};
use std::process::Stdio;

use serde::Serialize;
use tauri::{State, WebviewWindow};

use crate::SharedState;
use crate::app::windows::workspace_for_window;
use crate::shared::shell_env::ApplyEnvironment;

mod containment;
pub(crate) use containment::merged_branches;

pub(crate) mod review;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommit {
    hash: String,
    short_hash: String,
    author: String,
    email: String,
    date: String,
    subject: String,
    refs: Vec<String>,
    body: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GitBranches {
    branch: String,
    branches: Vec<String>,
    has_tracked_changes: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitChange {
    path: String,
    status: String,
    unstaged: bool,
    old_path: Option<String>,
}

/// Field/record separators keep subjects and multi-line bodies unambiguous.
const LOG_FORMAT: &str = "%H%x1f%h%x1f%an%x1f%ae%x1f%aI%x1f%s%x1f%D%x1f%b%x1e";
#[cfg(windows)]
pub(crate) const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
pub(crate) const NULL_DEVICE: &str = "/dev/null";

fn run_git_bytes(workspace: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = crate::shared::launcher::command("git");
    command
        .arg("--literal-pathspecs")
        .arg("-C")
        .arg(crate::shared::paths::display_path(workspace))
        .args(args);
    command.apply_environment();
    command.env("GIT_OPTIONAL_LOCKS", "0");
    command.env("GIT_TERMINAL_PROMPT", "0");
    let output = command
        .output()
        .map_err(|error| format!("Could not run git: {error}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.trim();
        return Err(if message.is_empty() {
            "git exited with an error.".to_string()
        } else {
            message.to_string()
        });
    }

    Ok(output.stdout)
}

fn run_git(workspace: &Path, args: &[&str]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&run_git_bytes(workspace, args)?).into_owned())
}

/// Stage every change in `workspace` and commit it as one step.
///
/// Returns the new commit SHA, or `None` when the worktree had no changes.
/// Hooks and GPG signing are disabled so an automated commit cannot block on
/// an interactive prompt; the repository's configured identity is used as-is,
/// so a missing `user.name`/`user.email` still fails with Git's own error.
pub(crate) fn commit_all(workspace: &Path, message: &str) -> Result<Option<String>, String> {
    run_git(workspace, &["add", "--all"])?;
    if run_git(workspace, &["diff", "--cached", "--name-only"])?
        .trim()
        .is_empty()
    {
        return Ok(None);
    }
    let hooks = format!("core.hooksPath={NULL_DEVICE}");
    run_git(
        workspace,
        &[
            "-c",
            &hooks,
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--no-verify",
            "--message",
            message,
        ],
    )?;
    let sha = run_git(workspace, &["rev-parse", "HEAD"])?;
    Ok(Some(sha.trim().to_owned()))
}

const MAX_PATCH_BYTES: usize = 1024 * 1024;
const MAX_COMMIT_PATCH_BYTES: usize = 200 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitDiff {
    pub patch: String,
    pub truncated: bool,
}

fn run_patch(workspace: &Path, args: &[&str], allow_one: bool) -> Result<String, String> {
    let (patch, truncated) = run_patch_capped(workspace, args, MAX_PATCH_BYTES, allow_one)?;
    if truncated {
        return Err("Diff exceeds the 1 MiB preview limit. Inspect it in your terminal with git diff or git show.".into());
    }
    Ok(patch)
}

fn is_repository(workspace: &Path) -> bool {
    run_git(workspace, &["rev-parse", "--is-inside-work-tree"])
        .map(|text| text.trim() == "true")
        .unwrap_or(false)
}

fn branches(workspace: &Path) -> Result<GitBranches, String> {
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }

    let branch = run_git(workspace, &["branch", "--show-current"])
        .map(|text| text.trim().to_string())
        .unwrap_or_default();
    let mut branches = local_branches(workspace).unwrap_or_default();
    let checked_out = other_worktree_branches(workspace);
    branches.retain(|branch| !checked_out.contains(branch));
    let has_tracked_changes = !run_git(
        workspace,
        &["status", "--porcelain=v1", "-z", "--untracked-files=no"],
    )?
    .is_empty();

    Ok(GitBranches {
        branch,
        branches,
        has_tracked_changes,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MergeTargets {
    branches: Vec<String>,
    default_branch: Option<String>,
}

pub(crate) fn merge_targets(workspace: &Path, source: &str) -> Result<MergeTargets, String> {
    let local = local_branches(workspace)?;
    let remote_head = run_git(
        workspace,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    )
    .ok();
    let configured = run_git(workspace, &["config", "--get", "init.defaultBranch"]).ok();
    let primary = remote_head
        .as_deref()
        .and_then(|reference| {
            reference
                .lines()
                .next()?
                .strip_prefix("refs/remotes/origin/")
        })
        .into_iter()
        .chain(["main", "master"])
        .chain(configured.as_deref().and_then(|value| value.lines().next()))
        .find(|candidate| local.iter().any(|branch| branch == candidate));
    let occupied = other_worktree_branches(workspace);
    let available: Vec<_> = local
        .iter()
        .filter(|branch| branch.as_str() != source && !occupied.contains(branch))
        .cloned()
        .collect();
    let default_branch = match primary {
        Some(primary) => available.iter().find(|branch| branch.as_str() == primary),
        None => available.first().filter(|_| available.len() == 1),
    }
    .cloned();
    Ok(MergeTargets {
        branches: available,
        default_branch,
    })
}

fn recent_commits(workspace: &Path) -> Result<Vec<GitCommit>, String> {
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }

    let format = format!("--format={LOG_FORMAT}");
    match run_git(
        workspace,
        &["log", "--max-count=100", "--no-color", &format],
    ) {
        Ok(output) => Ok(parse_log(&output)),
        // A freshly initialized repository has no HEAD to walk yet.
        Err(error) if error.contains("does not have any commits") => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// One line per commit reachable from `HEAD` after `base`, newest first.
pub(crate) fn log_oneline(
    workspace: &Path,
    base: Option<&str>,
    limit: usize,
) -> Result<Vec<String>, String> {
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }
    let range = base.map_or_else(|| "HEAD".to_string(), |base| format!("{base}..HEAD"));
    let limit = format!("--max-count={limit}");
    let output = run_git(
        workspace,
        &["log", "--oneline", "--no-color", &limit, &range],
    )?;
    Ok(output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// The raw porcelain status of the checkout, with no trailing newline.
pub(crate) fn status_porcelain(workspace: &Path) -> Result<String, String> {
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }
    run_git(
        workspace,
        &[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--",
            ".",
        ],
    )
    .map(|status| status.trim_end().to_string())
}

/// Branches checked out by another worktree, which this checkout cannot switch to.
fn other_worktree_branches(workspace: &Path) -> Vec<String> {
    let current = run_git(workspace, &["rev-parse", "--show-toplevel"])
        .ok()
        .and_then(|root| Path::new(root.trim()).canonicalize().ok());
    let Ok(output) = run_git(workspace, &["worktree", "list", "--porcelain", "-z"]) else {
        return Vec::new();
    };
    output
        .split("\0\0")
        .filter_map(|entry| {
            let mut fields = entry.split('\0');
            let path = fields.next()?.strip_prefix("worktree ")?;
            let path = Path::new(path);
            let canonical = path.canonicalize();
            if current.as_deref().is_some_and(|current| {
                crate::shared::paths::same_workspace(current, canonical.as_deref().unwrap_or(path))
            }) {
                return None;
            }
            fields
                .find_map(|field| field.strip_prefix("branch refs/heads/"))
                .map(str::to_owned)
        })
        .collect()
}

fn local_branches(workspace: &Path) -> Result<Vec<String>, String> {
    let output = run_git(
        workspace,
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=2)",
            "refs/heads/",
        ],
    )?;
    Ok(parse_branches(&output))
}

fn parse_branches(output: &str) -> Vec<String> {
    output
        .lines()
        .filter(|branch| !branch.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn switch(workspace: &Path, branch: &str) -> Result<(), String> {
    if branch.is_empty() || branch.starts_with('-') {
        return Err("Invalid branch name.".into());
    }
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }

    let reference = format!("refs/heads/{branch}");
    if run_git(workspace, &["show-ref", "--verify", "--quiet", &reference]).is_err() {
        return Err("Branch not found.".into());
    }

    run_git(workspace, &["switch", branch])?;
    Ok(())
}

pub fn changes(workspace: &Path) -> Result<Vec<GitChange>, String> {
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }

    let output = run_git(
        workspace,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            ".",
        ],
    )?;
    let prefix = run_git(workspace, &["rev-parse", "--show-prefix"])?;
    Ok(parse_status(
        &output,
        prefix.strip_suffix('\n').unwrap_or(&prefix),
    ))
}

pub fn diff(workspace: &Path, path: &str) -> Result<String, String> {
    worktree_patch(workspace, path, false)
}

/// The patch one commit introduced, capped for the card view.
///
/// Root commits have no parent; `git show` renders their initial tree instead.
pub fn diff_commit(workspace: &Path, sha: &str) -> Result<CommitDiff, String> {
    if !valid_hash(sha) {
        return Err("Invalid commit hash.".into());
    }
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }
    let parent = format!("{sha}^");
    let args = if run_git(workspace, &["rev-parse", "--verify", "--quiet", &parent]).is_ok() {
        vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--full-index",
            &parent,
            sha,
        ]
    } else {
        vec![
            "show",
            "--format=",
            "--no-color",
            "--no-ext-diff",
            "--full-index",
            sha,
        ]
    };
    let (patch, truncated) = run_patch_capped(workspace, &args, MAX_COMMIT_PATCH_BYTES, false)?;
    Ok(CommitDiff { patch, truncated })
}

fn run_patch_capped(
    workspace: &Path,
    args: &[&str],
    limit: usize,
    allow_one: bool,
) -> Result<(String, bool), String> {
    let mut command = crate::shared::launcher::command("git");
    command
        .arg("--literal-pathspecs")
        .arg("-C")
        .arg(crate::shared::paths::display_path(workspace))
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command.apply_environment();
    command.env("GIT_OPTIONAL_LOCKS", "0");
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not run git: {error}"))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.take(64 * 1024).read_to_end(&mut bytes);
        bytes
    });
    let mut bytes = Vec::new();
    let read = stdout.take((limit + 1) as u64).read_to_end(&mut bytes);
    let truncated = bytes.len() > limit;
    if truncated || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait();
    let errors = errors.join().unwrap_or_default();
    read.map_err(|error| format!("Could not read git diff: {error}"))?;
    if truncated {
        bytes.truncate(limit);
        return Ok((String::from_utf8_lossy(&bytes).into_owned(), true));
    }
    let status = status.map_err(|error| format!("Could not wait for git: {error}"))?;
    if !status.success() && !(allow_one && status.code() == Some(1)) {
        let message = String::from_utf8_lossy(&errors).trim().to_string();
        return Err(if message.is_empty() {
            "git exited with an error.".into()
        } else {
            message
        });
    }
    Ok((String::from_utf8_lossy(&bytes).into_owned(), false))
}

fn worktree_patch(workspace: &Path, path: &str, review: bool) -> Result<String, String> {
    if !valid_relative_path(path) {
        return Err("Invalid file path.".into());
    }
    if !is_repository(workspace) {
        return Err("This workspace is not a git repository.".into());
    }

    let status = run_git(
        workspace,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            path,
        ],
    )?;
    let code = status.get(..2).unwrap_or_default();
    let rename = (review && code.contains('A'))
        .then(|| rename_source(workspace, path))
        .flatten();

    // `git diff HEAD` omits untracked files, and an added file has no HEAD
    // version to compare against. Compare those with an empty file instead.
    let options = ["--no-color", "--no-ext-diff", "--full-index"];
    let mut options = options.to_vec();
    if review {
        options.extend([
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=3",
        ]);
    }

    if code == "??" || (code.contains('A') && rename.is_none()) {
        if workspace.join(path).symlink_metadata().is_ok() {
            let mut args = vec!["diff", "--no-index"];
            args.extend(&options);
            args.extend(["--", NULL_DEVICE, path]);
            return run_patch(workspace, &args, true);
        }

        // Added to the index and then deleted from the worktree: show the
        // still-staged version rather than a missing-file error.
        let mut args = vec!["diff", "--cached", "--relative", "--find-renames"];
        args.extend(&options);
        args.extend(["--", path]);
        return run_patch(workspace, &args, false);
    }

    let mut args = vec!["diff", "HEAD", "--relative", "--find-renames"];
    args.extend(&options);
    args.extend(["--", path]);
    if let Some(original) = &rename {
        args.push(original);
    }
    run_patch(workspace, &args, false)
}

fn rename_source(workspace: &Path, path: &str) -> Option<String> {
    let prefix = run_git(workspace, &["rev-parse", "--show-prefix"]).ok()?;
    let prefix = prefix.strip_suffix('\n').unwrap_or(&prefix);
    let status = run_git(
        workspace,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=no",
            "--",
            ".",
        ],
    )
    .ok()?;
    let mut records = status.split('\0');
    while let Some(record) = records.next() {
        let bytes = record.as_bytes();
        if bytes.get(2) != Some(&b' ') {
            continue;
        }
        let code = &bytes[..2];
        if code.contains(&b'R') || code.contains(&b'C') {
            let original = records.next()?;
            if code.contains(&b'R') && record[3..].strip_prefix(prefix) == Some(path) {
                return original
                    .strip_prefix(prefix)
                    .filter(|original| valid_relative_path(original))
                    .map(str::to_owned);
            }
        }
    }
    None
}

fn valid_hash(hash: &str) -> bool {
    (4..=64).contains(&hash.len()) && hash.chars().all(|c| c.is_ascii_hexdigit())
}

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn status_name(code: &str) -> &'static str {
    let bytes = code.as_bytes();
    if code == "??" {
        "untracked"
    } else if code == "DD" || code == "AA" || bytes.contains(&b'U') {
        "conflicted"
    } else if code.contains('R') {
        "renamed"
    } else if code.contains('C') {
        "copied"
    } else if code.contains('A') {
        "added"
    } else if code.contains('D') {
        "deleted"
    } else if code.contains('T') {
        "typechange"
    } else {
        "modified"
    }
}

fn parse_status(output: &str, prefix: &str) -> Vec<GitChange> {
    let mut records = output.split('\0');
    let mut changes = Vec::new();

    while let Some(record) = records.next() {
        if record.len() < 4 || record.as_bytes().get(2) != Some(&b' ') {
            continue;
        }

        let code = &record[..2];
        let original = if code.contains('R') || code.contains('C') {
            records.next()
        } else {
            None
        };
        let (path, status) = if let Some(path) = record[3..].strip_prefix(prefix) {
            (path, status_name(code))
        } else if code.contains('R') {
            let Some(path) = original.and_then(|path| path.strip_prefix(prefix)) else {
                continue;
            };
            (path, "deleted")
        } else {
            continue;
        };
        changes.push(GitChange {
            path: path.to_string(),
            status: status.to_string(),
            unstaged: code != "??" && record.as_bytes().get(1) != Some(&b' '),
            old_path: original
                .and_then(|original| original.strip_prefix(prefix))
                .filter(|original| *original != path)
                .map(str::to_owned),
        });
    }

    changes
}

fn parse_log(output: &str) -> Vec<GitCommit> {
    output
        .split('\u{1e}')
        .filter_map(|record| {
            let record = record.trim();
            if record.is_empty() {
                return None;
            }

            let mut fields = record.splitn(8, '\u{1f}');
            Some(GitCommit {
                hash: fields.next()?.to_string(),
                short_hash: fields.next()?.to_string(),
                author: fields.next()?.to_string(),
                email: fields.next()?.to_string(),
                date: fields.next()?.to_string(),
                subject: fields.next()?.to_string(),
                refs: parse_refs(fields.next()?),
                body: fields.next().unwrap_or_default().trim().to_string(),
            })
        })
        .collect()
}

fn parse_refs(field: &str) -> Vec<String> {
    let mut refs: Vec<String> = Vec::new();
    for entry in field.split(", ") {
        let entry = entry
            .trim()
            .strip_prefix("HEAD -> ")
            .unwrap_or(entry.trim());
        // Tags and symbolic refs such as `origin/HEAD` do not name a commit
        // directly, so only branches are useful as list markers.
        if entry.is_empty()
            || entry.starts_with("tag:")
            || entry.contains(" -> ")
            || entry.ends_with("/HEAD")
            || refs.iter().any(|existing| existing == entry)
        {
            continue;
        }
        refs.push(entry.to_string());
    }
    refs
}

#[tauri::command]
pub(crate) async fn git_log(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    workspace: Option<String>,
) -> Result<Vec<GitCommit>, String> {
    let workspace =
        crate::chat::worktree::view_directory(&state, window.label(), workspace.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || recent_commits(&workspace))
        .await
        .map_err(|error| format!("Could not read git history: {error}"))?
}

#[tauri::command]
pub(crate) async fn git_branches(
    window: WebviewWindow,
    state: State<'_, SharedState>,
) -> Result<GitBranches, String> {
    let workspace = workspace_for_window(&state, window.label())?;
    tauri::async_runtime::spawn_blocking(move || branches(&workspace))
        .await
        .map_err(|error| format!("Could not read git branches: {error}"))?
}

#[tauri::command]
pub(crate) async fn git_switch(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    branch: String,
) -> Result<(), String> {
    let label = window.label().to_string();
    let _mutation = super::worktrees::MUTATION.lock().await;
    if state.chat.window_busy(&label) {
        return Err("Stop the running chat before switching branches.".into());
    }
    let workspace = workspace_for_window(&state, &label)?;
    tauri::async_runtime::spawn_blocking(move || switch(&workspace, &branch))
        .await
        .map_err(|error| format!("Could not switch branches: {error}"))?
}

#[tauri::command]
pub(crate) async fn git_changes(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    workspace: Option<String>,
) -> Result<Vec<GitChange>, String> {
    let workspace =
        crate::chat::worktree::view_directory(&state, window.label(), workspace.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || changes(&workspace))
        .await
        .map_err(|error| format!("Could not read uncommitted changes: {error}"))?
}

#[tauri::command]
pub(crate) async fn git_diff(
    window: WebviewWindow,
    state: State<'_, SharedState>,
    path: String,
    workspace: Option<String>,
) -> Result<String, String> {
    let workspace =
        crate::chat::worktree::view_directory(&state, window.label(), workspace.as_deref())?;
    tauri::async_runtime::spawn_blocking(move || diff(&workspace, &path))
        .await
        .map_err(|error| format!("Could not read the file diff: {error}"))?
}

#[cfg(test)]
mod tests;
