//! Git workspace adapter for Braid.
//!
//! The crate keeps user repositories clean by running every isolated worktree, checkpoint, diff
//! and file watch through the `git` executable and its existing credential and hook configuration.
//! State that changes a repository is serialized per project and staged through temporary Git
//! indexes, so a checkpoint never rewrites the index a user is working with.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use braid_protocol::http::PullRequestState;

mod checkpoint;
mod diff;
mod error;
mod forge_read;
mod lock;
mod pr_sync;
mod push;
mod watcher;
mod worktree;

pub use diff::{DiffRequest, GitDiffService};
pub use error::GitError;
pub use forge_read::GitForgeReadService;
pub use pr_sync::GitPullRequestService;
pub use push::{CheckoutProgress, checkout_progress, push_preview};
pub use watcher::{WorkspaceFileChange, WorkspaceWatcher, WorkspaceWatcherConfig};
pub use worktree::{GitWorkspace, GitWorkspaceConfig};

/// Collect owned Git arguments from string literals.
pub(crate) fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// Build a `git` command bound to a working directory.
pub(crate) fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    command
}

/// Run Git and return its raw output without judging the exit status.
pub(crate) fn git_capture(dir: &Path, arguments: &[String]) -> Result<Output, GitError> {
    let output = git_command(dir)
        .args(arguments)
        .stdin(Stdio::null())
        .output()?;
    Ok(output)
}

/// Map a forge's pull-request state name onto the wire state.
///
/// GitHub reports `OPEN`/`DRAFT`/`MERGED`/`CLOSED`; any other value stays
/// `Unknown` instead of failing the read, so a new forge state never breaks the
/// stack projection.
pub(crate) fn wire_state(state: &str) -> PullRequestState {
    match state.to_ascii_uppercase().as_str() {
        "OPEN" => PullRequestState::Open,
        "DRAFT" => PullRequestState::Draft,
        "MERGED" => PullRequestState::Merged,
        "CLOSED" => PullRequestState::Closed,
        _ => PullRequestState::Unknown,
    }
}

/// Split a NUL-terminated `git` listing into its non-empty entries.
///
/// The listing commands (`ls-files`, `diff --name-only`) terminate every path
/// with a NUL byte so a name containing a newline stays one entry; a failed
/// command reports the Git stderr instead of an empty list.
pub(crate) fn zlist(output: &Output) -> Result<Vec<String>, GitError> {
    if !output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "git listing failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|chunk| !chunk.is_empty())
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect())
}

/// Run Git, rejecting a non-zero exit status with the stderr text.
pub(crate) fn git_success(dir: &Path, arguments: &[String]) -> Result<Output, GitError> {
    let output = git_capture(dir, arguments)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(GitError::git_unavailable(git_failure_message(
            arguments, &output,
        )))
    }
}

/// Run Git and return trimmed UTF-8 stdout.
pub(crate) fn git_text(dir: &Path, arguments: &[String]) -> Result<String, GitError> {
    let output = git_success(dir, arguments)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Run Git with extra environment entries and return its raw output.
pub(crate) fn git_capture_env(
    dir: &Path,
    arguments: &[String],
    environment: &[(String, String)],
) -> Result<Output, GitError> {
    let output = git_command(dir)
        .args(arguments)
        .envs(environment.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null())
        .output()?;
    Ok(output)
}

/// Run Git with extra environment entries and bounded stdin, returning raw output.
pub(crate) fn git_capture_input(
    dir: &Path,
    arguments: &[String],
    environment: &[(String, String)],
    input: &[u8],
) -> Result<Output, GitError> {
    use std::io::Write;

    let mut child = git_command(dir)
        .args(arguments)
        .envs(environment.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }
    Ok(child.wait_with_output()?)
}

/// Whether a successful Git invocation produced a non-empty stdout.
pub(crate) fn git_succeeds(dir: &Path, arguments: &[String]) -> bool {
    git_capture(dir, arguments).is_ok_and(|output| output.status.success())
}

/// Describe a failed invocation for the surfaced error message.
pub(crate) fn git_failure_message(arguments: &[String], output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        format!("git {} exited with {}", arguments.join(" "), output.status)
    } else {
        format!("git {}: {stderr}", arguments.join(" "))
    }
}

/// Whether a failed Git invocation reports an index or ref lock held by another process.
pub(crate) fn is_lock_conflict(error: &GitError) -> bool {
    let message = error.message().to_ascii_lowercase();
    message.contains(".lock")
        && (message.contains("file exists")
            || message.contains("unable to create")
            || message.contains("another git process"))
}

/// Read the branch `HEAD` currently points at in `root`.
///
/// A detached checkout, a missing repository or a directory Git cannot read answers an error so
/// callers keep the branch they already know instead of showing a synthetic name.
pub fn current_branch(root: &Path) -> Result<String, GitError> {
    let branch = git_text(root, &args(&["symbolic-ref", "--short", "HEAD"]))?;
    if branch.is_empty() || branch == "HEAD" {
        return Err(GitError::git_unavailable(format!(
            "{} is not on a named branch",
            root.display()
        )));
    }
    Ok(branch)
}

/// Whether `root` is inside a Git working tree this host can isolate worktrees from.
///
/// The probe matches the one the diff and watcher paths use, so a project registered on a
/// subdirectory of a repository reports the repository that owns it. A missing directory is not a
/// repository, and a failed probe is reported as `false` rather than surfacing an error.
pub fn is_repository(root: &Path) -> bool {
    root.is_dir() && git_succeeds(root, &args(&["rev-parse", "--git-dir"]))
}

/// Read the URL of the repository's `origin` remote in `root`.
///
/// A missing remote, a directory Git cannot read or an empty answer is reported as `None` so
/// callers simply hide the remote instead of surfacing an error.
pub fn origin_remote_url(root: &Path) -> Option<String> {
    let url = git_text(root, &args(&["remote", "get-url", "origin"])).ok()?;
    (!url.is_empty()).then_some(url)
}

/// Initialize a Git repository at `root` whose `HEAD` starts on `default_branch`.
///
/// The repository is created with `git init -b <branch>`; an older Git that does not understand
/// `-b` falls back to a plain `git init` followed by `git symbolic-ref HEAD
/// refs/heads/<branch>`. Re-initializing an existing repository is harmless: its branch and files
/// stay as they are whenever `HEAD` already points at `default_branch`.
pub fn init_repository(root: &Path, default_branch: &str) -> Result<(), GitError> {
    std::fs::create_dir_all(root)?;
    let initialized = git_capture(root, &args(&["init", "-b", default_branch]))?;
    if initialized.status.success() {
        return Ok(());
    }
    git_success(root, &args(&["init"]))?;
    let reference = format!("refs/heads/{default_branch}");
    git_success(root, &args(&["symbolic-ref", "HEAD", &reference]))?;
    Ok(())
}

/// Identity overrides used only when the host has no committer identity configured.
pub(crate) fn identity_overrides(dir: &Path) -> Vec<String> {
    let name = git_text(dir, &args(&["config", "--get", "user.name"])).unwrap_or_default();
    let email = git_text(dir, &args(&["config", "--get", "user.email"])).unwrap_or_default();
    if name.is_empty() || email.is_empty() {
        vec![
            "-c".to_owned(),
            "user.name=Braid".to_owned(),
            "-c".to_owned(),
            "user.email=braid@localhost".to_owned(),
        ]
    } else {
        Vec::new()
    }
}
