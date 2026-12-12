use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::shared::shell_env::ApplyEnvironment;
use crate::store::{NewUserTurn, Store};
use crate::tools::Cancel;

const POOL: &str = ".agents/worktrees";
const OUTPUT_LIMIT: u64 = 2 * 1024 * 1024;
pub(crate) static MUTATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionWorktree {
    pub active: Vec<Checkout>,
    pub created: Vec<Checkout>,
    #[serde(default)]
    pub restoring: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WaitingTurn>,
    #[serde(skip)]
    pub archived: bool,
}

impl SessionWorktree {
    pub fn directory<'a>(&'a self, project: &'a str) -> &'a str {
        self.active.last().map_or(project, |entry| &entry.path)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Checkout {
    pub path: String,
    pub source: String,
    pub common_dir: String,
    pub branch: Option<String>,
    pub base_commit: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreeRequest {
    pub name: Option<String>,
    pub from: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct WaitingTurn {
    pub turn: NewUserTurn,
    pub architecture: bool,
    pub request: Option<WorktreeRequest>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Head {
    pub branch: Option<String>,
    pub commit: Option<String>,
}

struct GitOutput {
    success: bool,
    code: Option<i32>,
    out: String,
}

async fn read_output(reader: impl AsyncRead + Unpin) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(OUTPUT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > OUTPUT_LIMIT {
        return Err("Git output exceeds the worktree limit.".into());
    }
    Ok(bytes)
}

async fn git_output(path: &Path, args: &[&str], allow_failure: bool) -> Result<GitOutput, String> {
    let mut command = crate::shared::launcher::async_command("git");
    command.as_std_mut().apply_environment();
    let hooks_path = format!("core.hooksPath={}", crate::workspace::git::NULL_DEVICE);
    command
        .args(["-c", &hooks_path, "-c", "core.fsmonitor=false", "-C"])
        .arg(crate::shared::paths::display_path(path))
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not run Git: {error}"))?;
    let mut tree = crate::shared::process_tree::ProcessTree::new(child.id());
    let stdout = child.stdout.take().expect("piped Git stdout");
    let stderr = child.stderr.take().expect("piped Git stderr");
    tokio::time::timeout(Duration::from_secs(90), async {
        let (out, errors, status) =
            tokio::try_join!(read_output(stdout), read_output(stderr), async {
                child.wait().await.map_err(|error| error.to_string())
            },)?;
        tree.disarm();
        if !status.success() && !allow_failure {
            let message = String::from_utf8_lossy(&errors);
            return Err(if message.trim().is_empty() {
                format!("Git exited with {status}.")
            } else {
                message.trim().to_owned()
            });
        }
        let out = String::from_utf8(out)
            .map_err(|_| "Git returned an unsupported path or reference encoding.")?;
        Ok(GitOutput {
            success: status.success(),
            code: status.code(),
            out,
        })
    })
    .await
    .map_err(|_| "Git worktree operation timed out.".to_owned())?
}

async fn git(path: &Path, args: &[&str]) -> Result<String, String> {
    Ok(git_output(path, args, false).await?.out)
}

fn without_newline(value: &str) -> &str {
    value.strip_suffix('\n').unwrap_or(value)
}

async fn git_path(path: &Path, args: &[&str]) -> Result<PathBuf, String> {
    let output = git(path, args).await?;
    Path::new(without_newline(&output))
        .canonicalize()
        .map_err(|error| error.to_string())
}

async fn root(path: &Path) -> Result<PathBuf, String> {
    git_path(path, &["rev-parse", "--show-toplevel"]).await
}

async fn common(path: &Path) -> Result<PathBuf, String> {
    git_path(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
}

fn text(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| "The worktree path must be valid UTF-8.".into())
}

pub(crate) async fn head(path: &Path) -> Result<Head, String> {
    let branch = git(path, &["branch", "--show-current"]).await?;
    let commit = git_output(path, &["rev-parse", "--short", "HEAD"], true).await?;
    Ok(Head {
        branch: (!branch.trim().is_empty()).then(|| branch.trim().to_owned()),
        commit: commit.success.then(|| commit.out.trim().to_owned()),
    })
}

fn relative_name(name: &str) -> Result<&Path, String> {
    let path = Path::new(name);
    if name.is_empty()
        || name.starts_with('-')
        || name.split('/').any(|part| {
            part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git")
        })
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("Enter a relative Git branch name.".into());
    }
    Ok(path)
}

fn assure_pool_path(source: &Path, name: &Path, prepare: bool) -> Result<PathBuf, String> {
    let target = source.join(POOL).join(name);
    let mut current = source.to_path_buf();
    for part in Path::new(POOL).join(name).components() {
        current.push(part);
        if current == target {
            break;
        }
        match current.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && prepare => {
                match std::fs::create_dir(&current) {
                    Ok(()) if current == source.join(POOL) => {
                        let mut ignore = std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(current.join(".gitignore"))
                            .map_err(|error| error.to_string())?;
                        std::io::Write::write_all(&mut ignore, b"*\n")
                            .map_err(|error| error.to_string())?;
                    }
                    Ok(()) => {}
                    Err(error) => return Err(error.to_string()),
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            _ => return Err(format!("Invalid worktree parent: {}", current.display())),
        }
    }
    Ok(target)
}

async fn branch_exists(source: &Path, name: &str) -> Result<bool, String> {
    Ok(git_output(
        source,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{name}"),
        ],
        true,
    )
    .await?
    .success)
}

async fn materialize(path: &Path, commit: &str) -> Result<(), String> {
    let keys = git_output(
        path,
        &[
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            "^filter\\.",
        ],
        true,
    )
    .await?;
    if !keys.success && keys.code != Some(1) {
        return Err("Could not read Git checkout filter configuration.".into());
    }
    let mut filters = std::collections::BTreeSet::new();
    for key in keys.out.split('\0').filter(|key| !key.is_empty()) {
        if let Some((filter, _)) = key.rsplit_once('.') {
            filters.insert(filter);
        }
    }
    let mut options = Vec::new();
    for filter in filters {
        for (key, value) in [
            ("clean", ""),
            ("smudge", ""),
            ("process", ""),
            ("required", "false"),
        ] {
            options.push("-c".to_owned());
            options.push(format!("{filter}.{key}={value}"));
        }
    }
    let mut args: Vec<_> = options.iter().map(String::as_str).collect();
    args.extend([
        "read-tree",
        "--reset",
        "-u",
        "--no-recurse-submodules",
        commit,
    ]);
    git(path, &args).await?;
    Ok(())
}

async fn registered(source: &Path, target: &Path) -> Result<Option<Vec<String>>, String> {
    let listing = git(source, &["worktree", "list", "--porcelain", "-z"]).await?;
    Ok(listing.split("\0\0").find_map(|entry| {
        let mut fields = entry.split('\0');
        let path = fields.next()?.strip_prefix("worktree ")?;
        crate::shared::paths::same_workspace(Path::new(path), target)
            .then(|| fields.map(str::to_owned).collect())
    }))
}

async fn worktrees_on_branch(source: &Path, branch: &str) -> Result<Vec<String>, String> {
    let listing = git(source, &["worktree", "list", "--porcelain", "-z"]).await?;
    let reference = format!("branch refs/heads/{branch}");
    Ok(listing
        .split("\0\0")
        .filter_map(|entry| {
            let mut fields = entry.split('\0');
            let path = fields.next()?.strip_prefix("worktree ")?;
            fields
                .any(|field| field == reference)
                .then(|| path.to_owned())
        })
        .collect())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskMerge {
    changed: bool,
    updated_project: bool,
    cleanup_warning: Option<String>,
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

fn stopped(cancel: &Cancel) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("Worktree operation stopped.".into())
    } else {
        Ok(())
    }
}

pub(crate) async fn create(
    directory: &Path,
    request: WorktreeRequest,
    fallback: &str,
    cancel: &Cancel,
    phase: impl Fn(&str),
) -> Result<Checkout, String> {
    let branch = request.name.as_deref().unwrap_or(fallback);
    let name = relative_name(branch)?;
    let source = root(directory).await?;
    let common_dir = common(&source).await?;
    if !crate::shared::paths::is_inside(&source, &common_dir) {
        return Err(
            "This checkout's shared Git directory is outside the checkout, so no worktree can be created from it."
                .into(),
        );
    }
    let revision = request.from.as_deref().unwrap_or("HEAD");
    phase("prepare");
    git(
        &source,
        &["check-ref-format", &format!("refs/heads/{branch}")],
    )
    .await
    .map_err(|_| "Invalid Git branch name.".to_owned())?;
    if branch == "HEAD" || branch_exists(&source, branch).await? {
        return Err(format!("Branch already exists or is reserved: {branch}"));
    }
    let commit = git(
        &source,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )
    .await?;
    let commit = commit.trim();
    stopped(cancel)?;
    let target = assure_pool_path(&source, name, true)?;
    let path = text(&target)?.to_owned();
    let argument = crate::shared::paths::display_path(&target);
    std::fs::create_dir(&target)
        .map_err(|error| format!("Could not allocate worktree {path}: {error}"))?;
    let result = async {
        git(
            &source,
            &[
                "worktree",
                "add",
                "--no-checkout",
                "-b",
                branch,
                "--",
                &argument,
                commit,
            ],
        )
        .await?;
        stopped(cancel)?;
        phase("checkout");
        tokio::select! {
            _ = cancel.cancelled() => return Err("Worktree operation stopped.".into()),
            result = materialize(&target, commit) => result?,
        }
        stopped(cancel)?;
        if root(&target).await? != target || common(&target).await? != common_dir {
            return Err("Could not verify the new worktree's checkout.".into());
        }
        Ok(Checkout {
            path: path.clone(),
            source: text(&source)?.to_owned(),
            common_dir: text(&common_dir)?.to_owned(),
            branch: Some(branch.to_owned()),
            base_commit: Some(commit.to_owned()),
        })
    }
    .await;
    result.map_err(|error: String| {
        format!("{error} Any checkout and branch created at {path} have been retained.")
    })
}

pub(crate) async fn enter(directory: &Path, name: &str) -> Result<Option<Checkout>, String> {
    let source = root(directory).await?;
    let target = assure_pool_path(&source, relative_name(name)?, false)?;
    if !target.is_dir() {
        return Ok(None);
    }
    if target.canonicalize().ok().as_deref() != Some(&target)
        || registered(&source, &target).await?.is_none()
        || root(&target).await? != target
    {
        return Ok(None);
    }
    let common_dir = common(&source).await?;
    if common(&target).await? != common_dir {
        return Ok(None);
    }
    Ok(Some(Checkout {
        path: text(&target)?.to_owned(),
        source: text(&source)?.to_owned(),
        common_dir: text(&common_dir)?.to_owned(),
        branch: head(&target).await?.branch,
        base_commit: None,
    }))
}

async fn recorded_target(entry: &Checkout) -> Result<PathBuf, String> {
    let source = Path::new(&entry.source);
    let path = Path::new(&entry.path);
    if root(source).await? != source || common(source).await? != Path::new(&entry.common_dir) {
        return Err("The worktree's source repository changed.".into());
    }
    let name = path
        .strip_prefix(source.join(POOL))
        .map_err(|_| "The recorded worktree is outside its pool.")?;
    assure_pool_path(source, relative_name(text(name)?)?, false)
}

pub(crate) async fn restore(
    entry: &Checkout,
    cancel: &Cancel,
    phase: impl Fn(&str),
) -> Result<bool, String> {
    let source = Path::new(&entry.source);
    let target = recorded_target(entry).await?;
    if target.symlink_metadata().is_ok() {
        return Err("The recorded worktree path is already occupied.".into());
    }
    let branch = entry
        .branch
        .as_deref()
        .ok_or("The branch for this worktree is unavailable.")?;
    let branch_ref = format!("refs/heads/{branch}");
    let exists = branch_exists(source, branch).await?;
    let base = if exists {
        &branch_ref
    } else {
        entry
            .base_commit
            .as_ref()
            .ok_or("The original worktree branch no longer exists.")?
    };
    phase("prepare");
    let commit = git(
        source,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )
    .await?;
    let commit = commit.trim();
    let argument = crate::shared::paths::display_path(&target);
    if let Some(fields) = registered(source, &target).await? {
        if fields
            .iter()
            .any(|field| field.starts_with("locked") || field == "bare")
        {
            return Err("The recorded worktree is locked.".into());
        }
        stopped(cancel)?;
        git(source, &["worktree", "remove", "--", &argument]).await?;
    }
    stopped(cancel)?;
    let name = target
        .strip_prefix(source.join(POOL))
        .map_err(|_| "The recorded worktree is outside its pool.")?;
    assure_pool_path(source, name, true)?;
    std::fs::create_dir(&target).map_err(|error| error.to_string())?;
    if exists {
        git(
            source,
            &["worktree", "add", "--no-checkout", "--", &argument, branch],
        )
        .await?;
    } else {
        git(
            source,
            &[
                "worktree",
                "add",
                "--no-checkout",
                "-b",
                branch,
                "--",
                &argument,
                commit,
            ],
        )
        .await?;
    }
    phase("checkout");
    tokio::select! {
        _ = cancel.cancelled() => Err(format!("Restore stopped. The checkout and branch at {} were retained.", entry.path)),
        result = materialize(&target, "HEAD") => result,
    }?;
    validate(entry).await?;
    Ok(!exists)
}

pub(crate) async fn validate(entry: &Checkout) -> Result<(), String> {
    let target = Path::new(&entry.path);
    if !target.is_dir()
        || target.canonicalize().ok().as_deref() != Some(target)
        || root(target).await? != target
        || common(target).await? != Path::new(&entry.common_dir)
    {
        return Err(format!("Worktree is unavailable: {}", entry.path));
    }
    Ok(())
}

/// Task runs must stay on the named branch in the original repository.
pub(crate) async fn validate_task_checkout(
    project: &Path,
    path: &Path,
    branch: Option<&str>,
) -> Result<(), String> {
    let branch = branch.ok_or("The task has no recorded branch.")?;
    if root(path).await? != path.canonicalize().map_err(|e| e.to_string())?
        || common(project).await? != common(path).await?
    {
        return Err("The task checkout no longer belongs to this repository.".into());
    }
    let current = head(path).await?;
    if current.branch.as_deref() != Some(branch) || current.commit.is_none() {
        return Err(format!(
            "Restore task branch {branch} in the task worktree before continuing."
        ));
    }
    Ok(())
}

/// Reconstruct the checkout record tasks keep only as path and branch.
pub(crate) async fn checkout_at(
    source: &Path,
    path: &Path,
    branch: Option<&str>,
) -> Result<Checkout, String> {
    let source = source.canonicalize().map_err(|error| {
        format!(
            "The project checkout is unavailable at {}: {error}",
            source.display()
        )
    })?;
    let target = path.canonicalize().map_err(|error| {
        format!(
            "The task worktree is unavailable at {}: {error}",
            path.display()
        )
    })?;
    if root(&target).await? != target {
        return Err(format!(
            "The task worktree is unavailable: {}",
            target.display()
        ));
    }
    let common_dir = common(&target).await?;
    Ok(Checkout {
        path: text(&target)?.to_owned(),
        source: text(&source)?.to_owned(),
        common_dir: text(&common_dir)?.to_owned(),
        branch: branch.map(str::to_owned),
        base_commit: None,
    })
}

pub(crate) async fn cleanup(store: &Store, entry: &Checkout) -> Result<bool, String> {
    let source = Path::new(&entry.source);
    let path = recorded_target(entry).await?;
    let Some(branch) = &entry.branch else {
        return Ok(false);
    };
    if !path.is_dir() || store.worktree_referenced_except(&path, None, &[])? {
        return Ok(false);
    }
    validate(entry).await?;
    let Some(fields) = registered(source, &path).await? else {
        return Ok(false);
    };
    if !fields.contains(&format!("branch refs/heads/{branch}"))
        || fields
            .iter()
            .any(|field| field.starts_with("locked") || field.starts_with("prunable"))
        || head(&path).await?.branch.as_ref() != Some(branch)
        || !git(
            &path,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignore-submodules=none",
            ],
        )
        .await?
        .is_empty()
    {
        return Ok(false);
    }
    let modules = git(
        &path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "modules",
        ],
    )
    .await?;
    if Path::new(without_newline(&modules)).exists()
        || store.worktree_referenced_except(&path, None, &[])?
    {
        return Ok(false);
    }
    git(source, &["worktree", "remove", "--", &entry.path]).await?;
    Ok(true)
}

/// The task worktree has uncommitted or untracked changes.
pub(crate) const TASK_WORKTREE_DIRTY: &str = "TASK_WORKTREE_DIRTY";

/// Abort when deleting the task branch would take it out of another checkout.
async fn ensure_branch_free(
    source: &Path,
    branch: &str,
    target: Option<&Path>,
) -> Result<(), String> {
    if head(source).await?.branch.as_deref() == Some(branch) {
        return Err(format!(
            "The local branch {branch} is checked out in the project. Switch branches before removing this task."
        ));
    }
    for path in worktrees_on_branch(source, branch).await? {
        if target
            .is_none_or(|target| !crate::shared::paths::same_workspace(Path::new(&path), target))
        {
            return Err(format!(
                "The local branch {branch} is checked out by another worktree at {path}."
            ));
        }
    }
    Ok(())
}

/// Remove the checkout and local branch owned by one task.
///
/// The task and its card sessions still exist when this runs, so they are
/// explicitly excepted from the ownership check. Missing worktrees and
/// branches are treated as already deleted so a failed deletion can be
/// retried. The remote branch is never touched.
pub(crate) async fn remove_task_worktree(
    store: &Store,
    project: &Path,
    path: Option<&Path>,
    branch: Option<&str>,
    task_id: &str,
    card_sessions: &[String],
    force: bool,
) -> Result<(), String> {
    let source = root(project).await?;
    if let Some(path) = path
        && store.worktree_referenced_except(path, Some(task_id), card_sessions)?
    {
        return Err(
            "The task worktree is also used by another task or chat, so it was kept.".into(),
        );
    }

    let branch = branch.filter(|branch| !branch.trim().is_empty());
    let branch_present = match branch {
        Some(branch) => {
            let exists = branch_exists(&source, branch).await?;
            if exists {
                git(
                    &source,
                    &["check-ref-format", &format!("refs/heads/{branch}")],
                )
                .await
                .map_err(|_| format!("Invalid task branch name: {branch}"))?;
                ensure_branch_free(&source, branch, path).await?;
            }
            exists
        }
        None => false,
    };

    if let Some(path) = path
        && registered(&source, path).await?.is_some()
    {
        if path.is_dir() {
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
            if !status.is_empty() && !force {
                return Err(format!(
                    "{TASK_WORKTREE_DIRTY}: The task worktree has uncommitted changes."
                ));
            }
            let argument = crate::shared::paths::display_path(path);
            let mut args = vec!["worktree", "remove"];
            if force {
                args.push("--force");
            }
            args.extend(["--", argument.as_str()]);
            git(&source, &args).await?;
        } else {
            git(&source, &["worktree", "prune"]).await?;
        }
    }

    if branch_present {
        let branch = branch.expect("checked above");
        if branch_exists(&source, branch).await? {
            git(&source, &["branch", "-D", "--", branch]).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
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
}
