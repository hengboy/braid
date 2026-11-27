//! Temporary-index checkpoint snapshots, restore alignment and reference deletion.
//!
//! A snapshot is built from a copy of the user's real index so staged and unstaged work is captured
//! without touching what `git status` reports. The temporary index is always removed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    CheckpointSnapshot,
};
use braid_protocol::error::ErrorCode;

use crate::error::GitError;
use crate::lock::with_lock_retry;
use crate::worktree::{GitWorkspace, common_dir, main_checkout_root};
use crate::{args, git_capture, git_capture_env, git_capture_input, git_text};

/// Remove the temporary index at the end of the operation, whatever the outcome.
struct TemporaryIndex(PathBuf);

impl Drop for TemporaryIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(crate) async fn create_checkpoint(
    workspace: &GitWorkspace,
    request: CheckpointRequest,
) -> Result<CheckpointSnapshot, GitError> {
    let _guard = workspace.locks.acquire(&request.project_id).await;
    validate_ref_component(&request.thread_id)?;
    validate_ref_component(&request.checkpoint_id)?;

    let worktree = request
        .worktree_path
        .canonicalize()
        .map_err(|error| GitError::not_found(format!("worktree does not exist: {error}")))?;
    let common = common_dir(&worktree)?;
    workspace.remember_repository(&request.project_id, &main_checkout_root(&common)?);

    let index_path = git_text(
        &worktree,
        &args(&["rev-parse", "--path-format=absolute", "--git-path", "index"]),
    )?;
    let index_path = PathBuf::from(index_path);
    let temporary = index_path
        .parent()
        .map(|parent| parent.join(format!(".braid-tmp-idx-{}-{}", std::process::id(), nanos())))
        .ok_or_else(|| GitError::git_unavailable("Git index has no parent directory"))?;
    let temporary = TemporaryIndex(temporary);
    if index_path.exists() {
        std::fs::copy(&index_path, &temporary.0)?;
    }
    let environment = vec![(
        "GIT_INDEX_FILE".to_owned(),
        temporary.0.to_string_lossy().into_owned(),
    )];

    let tracked = zlist(&git_capture(
        &worktree,
        &args(&[
            "ls-files",
            "--cached",
            "--modified",
            "--exclude-standard",
            "-z",
        ]),
    )?)?;
    let untracked = zlist(&git_capture(
        &worktree,
        &args(&["ls-files", "--others", "--exclude-standard", "-z"]),
    )?)?;

    let mut skipped = BTreeSet::new();
    for path in nested_git_paths(&worktree) {
        skipped.insert(path);
    }
    let mut included = Vec::new();
    for path in &tracked {
        if excluded_path(path, &worktree, request.max_file_bytes) {
            skipped.insert(path.clone());
        } else {
            included.push(path.clone());
        }
    }
    // An excess of untracked files makes the snapshot fail safe: none are captured, and every path
    // is reported so the caller can warn about the omitted work.
    let untracked_fits = untracked.len() as u64 <= request.max_untracked;
    for path in &untracked {
        if !untracked_fits || excluded_path(path, &worktree, request.max_file_bytes) {
            skipped.insert(path.clone());
        } else {
            included.push(path.clone());
        }
    }
    included.sort();
    included.dedup();
    included.retain(|path| !skipped.contains(path));

    for path in &skipped {
        let _ = git_capture_env(
            &worktree,
            &args(&["rm", "--cached", "--ignore-unmatch", "--quiet", "--", path]),
            &environment,
        );
    }

    if !included.is_empty() {
        let mut input = Vec::new();
        for path in &included {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
        let output = git_capture_input(
            &worktree,
            &args(&["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"]),
            &environment,
            &input,
        )?;
        if !output.status.success() {
            return Err(GitError::git_unavailable(format!(
                "git add failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
    }

    let tree_output = git_capture_env(&worktree, &args(&["write-tree"]), &environment)?;
    if !tree_output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "git write-tree failed: {}",
            String::from_utf8_lossy(&tree_output.stderr).trim()
        )));
    }
    let tree = String::from_utf8_lossy(&tree_output.stdout)
        .trim()
        .to_owned();

    let mut commit = crate::identity_overrides(&worktree);
    commit.extend(args(&["commit-tree", &tree]));
    if let Ok(head) = git_text(&worktree, &args(&["rev-parse", "HEAD"]))
        && !head.is_empty()
    {
        commit.extend(args(&["-p", &head]));
    }
    commit.extend(args(&["-m", "braid checkpoint snapshot"]));
    let commit_sha = git_text(&worktree, &commit)?;

    let git_ref = format!(
        "refs/braid/checkpoints/{}/{}",
        request.thread_id, request.checkpoint_id
    );
    let output = with_lock_retry(|| {
        let output = git_capture(&worktree, &args(&["update-ref", &git_ref, &commit_sha]))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(GitError::git_unavailable(format!(
                "git update-ref failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    })
    .await;
    output?;

    Ok(CheckpointSnapshot {
        git_ref,
        commit_sha,
        skipped_files: skipped.into_iter().collect(),
    })
}

pub(crate) async fn restore_checkpoint(
    workspace: &GitWorkspace,
    request: CheckpointRestoreRequest,
) -> Result<CheckpointRestoreOutcome, GitError> {
    let _guard = workspace.locks.acquire(&request.project_id).await;
    let worktree = request
        .worktree_path
        .canonicalize()
        .map_err(|error| GitError::not_found(format!("worktree does not exist: {error}")))?;
    let commit = git_text(
        &worktree,
        &args(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{}^{{commit}}", request.commit_sha),
        ]),
    )
    .map_err(|_| GitError::not_found("checkpoint commit does not exist"))?;

    let snapshot_sizes = tree_sizes(&worktree, &commit)?;
    let protected = ProtectedPaths::scan(&worktree)?;
    let current = current_files(&worktree)?;

    // A path is affected only when the restore could reach it: a path the snapshot omitted for its
    // own circuit breakers, or a file that now exceeds the capture limit. A snapshot cannot restore
    // content it never captured, so an affected path absent from the target tree stays on disk.
    let mut affected = BTreeSet::new();
    for path in &request.skipped_files {
        if !protected.contains(path) {
            affected.insert(path.clone());
        }
    }
    for path in current.iter().chain(snapshot_sizes.keys()) {
        if protected.contains(path) {
            continue;
        }
        let oversized_on_disk = std::fs::metadata(worktree.join(path))
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() > request.max_file_bytes);
        let oversized_in_snapshot = snapshot_sizes
            .get(path)
            .is_some_and(|size| *size > request.max_file_bytes);
        if oversized_on_disk || oversized_in_snapshot {
            affected.insert(path.clone());
        }
    }
    let affected: Vec<String> = affected.into_iter().collect();

    if !affected.is_empty() && !request.confirm_skipped_files {
        return Ok(CheckpointRestoreOutcome {
            affected_skipped_files: affected,
            requires_confirmation: true,
        });
    }

    write_snapshot_tree(&worktree, &commit)?;
    // Everything the target tree does not contain and that is neither protected nor an affected
    // skipped path was added after the snapshot, so it is removed; a skipped path is never deleted.
    let mut removed = Vec::new();
    for path in &current {
        if snapshot_sizes.contains_key(path) || protected.contains(path) || affected.contains(path)
        {
            continue;
        }
        let target = worktree.join(path);
        let Ok(metadata) = std::fs::symlink_metadata(&target) else {
            continue;
        };
        if metadata.is_dir() {
            continue;
        }
        std::fs::remove_file(&target)?;
        removed.push(path.clone());
    }
    prune_emptied_directories(&worktree, &removed)?;

    Ok(CheckpointRestoreOutcome {
        affected_skipped_files: affected,
        requires_confirmation: false,
    })
}

pub(crate) async fn delete_checkpoint(
    workspace: &GitWorkspace,
    request: CheckpointDeletion,
) -> Result<(), GitError> {
    let _guard = workspace.locks.acquire(&request.project_id).await;
    if !request.git_ref.starts_with("refs/braid/checkpoints/") {
        return Err(GitError::new(
            ErrorCode::ValidationFailed,
            "only Braid checkpoint refs may be deleted",
        ));
    }
    // A host that restarted holds no in-memory project map, so an explicit repository root from the
    // persisted project row is authoritative; the recorded map stays the fallback for older callers.
    let repository = if request.repository_root.as_os_str().is_empty() {
        workspace
            .repository_for(&request.project_id)
            .ok_or_else(|| GitError::not_found("project repository is not known"))?
    } else {
        request.repository_root
    };
    with_lock_retry(|| {
        let output = git_capture(&repository, &args(&["update-ref", "-d", &request.git_ref]))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(GitError::git_unavailable(format!(
                "git update-ref -d failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    })
    .await
}

/// Paths a restore must never write or delete, whatever the snapshot or the caller recorded.
struct ProtectedPaths {
    nested_git: BTreeSet<String>,
    ignored: BTreeSet<String>,
}

impl ProtectedPaths {
    fn scan(worktree: &Path) -> Result<Self, GitError> {
        Ok(Self {
            nested_git: nested_git_paths(worktree).into_iter().collect(),
            ignored: zlist(&git_capture(
                worktree,
                &args(&[
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "-z",
                ]),
            )?)?
            .into_iter()
            .collect(),
        })
    }

    fn contains(&self, path: &str) -> bool {
        if path
            .split('/')
            .any(|component| component == ".git" || SCAN_SKIP_DIRECTORIES.contains(&component))
        {
            return true;
        }
        if self
            .nested_git
            .iter()
            .any(|nested| path == nested || path.starts_with(&format!("{nested}/")))
        {
            return true;
        }
        let mut current = path;
        loop {
            if self.ignored.contains(current) {
                return true;
            }
            match current.rfind('/') {
                Some(index) => current = &current[..index],
                None => return false,
            }
        }
    }
}

/// Regular files a restore may align: tracked paths plus untracked paths Git does not ignore.
fn current_files(worktree: &Path) -> Result<BTreeSet<String>, GitError> {
    let mut files: BTreeSet<String> = zlist(&git_capture(
        worktree,
        &args(&["ls-files", "--cached", "-z"]),
    )?)?
    .into_iter()
    .collect();
    files.extend(zlist(&git_capture(
        worktree,
        &args(&["ls-files", "--others", "--exclude-standard", "-z"]),
    )?)?);
    Ok(files)
}

/// Blob paths of a commit with their byte sizes.
fn tree_sizes(worktree: &Path, commit: &str) -> Result<BTreeMap<String, u64>, GitError> {
    let output = git_capture(
        worktree,
        &args(&["ls-tree", "-r", "-l", "-z", "--full-tree", commit]),
    )?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "git ls-tree failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let mut sizes = BTreeMap::new();
    for chunk in output.stdout.split(|byte| *byte == 0) {
        if chunk.is_empty() {
            continue;
        }
        let entry = String::from_utf8_lossy(chunk);
        let Some((metadata, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut fields = metadata.split_whitespace();
        let _mode = fields.next();
        let kind = fields.next().unwrap_or_default();
        let _object = fields.next();
        if kind != "blob" {
            continue;
        }
        if let Some(size) = fields.next().and_then(|raw| raw.parse::<u64>().ok()) {
            sizes.insert(path.to_owned(), size);
        }
    }
    Ok(sizes)
}

/// Materialize every file of a commit through a throw-away index.
///
/// `read-tree` plus `checkout-index` writes the working tree without touching the user's real index,
/// so `git status` keeps the operator's staged changes intact even if the host stops mid-restore.
fn write_snapshot_tree(worktree: &Path, commit: &str) -> Result<(), GitError> {
    let index_path = PathBuf::from(git_text(
        worktree,
        &args(&["rev-parse", "--path-format=absolute", "--git-path", "index"]),
    )?);
    let parent = index_path
        .parent()
        .ok_or_else(|| GitError::git_unavailable("Git index has no parent directory"))?;
    let temporary = TemporaryIndex(parent.join(format!(
        ".braid-restore-idx-{}-{}",
        std::process::id(),
        nanos()
    )));
    let environment = vec![(
        "GIT_INDEX_FILE".to_owned(),
        temporary.0.to_string_lossy().into_owned(),
    )];
    for command in [
        vec!["read-tree", commit],
        vec!["checkout-index", "-a", "-f"],
    ] {
        let output = git_capture_env(worktree, &args(&command), &environment)?;
        if !output.status.success() {
            return Err(GitError::git_unavailable(format!(
                "git {} failed: {}",
                command[0],
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
    }
    Ok(())
}

/// Remove directories under the worktree that the restore emptied, deepest first.
fn prune_emptied_directories(worktree: &Path, removed: &[String]) -> Result<(), GitError> {
    let mut directories = BTreeSet::new();
    for path in removed {
        let mut current = Path::new(path).parent();
        while let Some(directory) = current {
            if directory.as_os_str().is_empty() {
                break;
            }
            directories.insert(directory.to_path_buf());
            current = directory.parent();
        }
    }
    // Deepest paths first so a parent is only removed after its children are gone.
    for directory in directories.iter().rev() {
        let absolute = worktree.join(directory);
        if std::fs::read_dir(&absolute).is_ok_and(|mut entries| entries.next().is_none()) {
            std::fs::remove_dir(&absolute)?;
        }
    }
    Ok(())
}

/// Directories that never contribute a useful snapshot and would make a filesystem scan expensive.
const SCAN_SKIP_DIRECTORIES: [&str; 4] = ["node_modules", "target", "dist", ".venv"];

/// Find nested Git metadata directories that Git's own listing deliberately hides.
fn nested_git_paths(root: &Path) -> Vec<String> {
    let top_level_git = root.join(".git");
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path == top_level_git {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                let name = entry.file_name();
                if name == ".git" {
                    if let Ok(relative) = path.strip_prefix(root) {
                        found.push(relative.to_string_lossy().replace('\\', "/"));
                    }
                    continue;
                }
                if SCAN_SKIP_DIRECTORIES.iter().any(|skipped| name == *skipped) {
                    continue;
                }
                stack.push(path);
            }
        }
    }
    found
}

/// A path is excluded when it is oversized, nests its own Git metadata, or lives in a build or
/// dependency directory whose contents never belong in a snapshot.
fn excluded_path(path: &str, worktree: &Path, max_file_bytes: u64) -> bool {
    if path
        .split('/')
        .any(|component| component == ".git" || SCAN_SKIP_DIRECTORIES.contains(&component))
    {
        return true;
    }
    match std::fs::metadata(worktree.join(path)) {
        Ok(metadata) if metadata.is_file() => metadata.len() > max_file_bytes,
        Ok(_) => false,
        Err(_) => false,
    }
}

fn validate_ref_component(value: &str) -> Result<(), GitError> {
    let invalid = value.is_empty()
        || value.contains('/')
        || value.contains("..")
        || value.chars().any(|character| {
            character.is_control()
                || character.is_whitespace()
                || matches!(
                    character,
                    '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '@' | '{' | '}'
                )
        });
    if invalid {
        return Err(GitError::new(
            ErrorCode::ValidationFailed,
            format!("invalid checkpoint identifier: {value:?}"),
        ));
    }
    Ok(())
}

fn zlist(output: &std::process::Output) -> Result<Vec<String>, GitError> {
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

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}
