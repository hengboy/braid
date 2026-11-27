//! Temporary-index checkpoint snapshots, restore alignment and reference deletion.
//!
//! A snapshot is built from a copy of the user's real index so staged and unstaged work is captured
//! without touching what `git status` reports. The temporary index is always removed.

use std::collections::BTreeSet;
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

    let snapshot_files: BTreeSet<String> = zlist(&git_capture(
        &worktree,
        &args(&["ls-tree", "-r", "-z", "--name-only", &commit]),
    )?)?
    .into_iter()
    .collect();
    let untracked = zlist(&git_capture(
        &worktree,
        &args(&["ls-files", "--others", "--exclude-standard", "-z"]),
    )?)?;
    let affected: Vec<String> = untracked
        .into_iter()
        .filter(|path| !snapshot_files.contains(path))
        .collect();

    if !affected.is_empty() && !request.confirm_skipped_files {
        return Ok(CheckpointRestoreOutcome {
            affected_skipped_files: affected,
            requires_confirmation: true,
        });
    }

    let output = git_capture(&worktree, &args(&["checkout", &commit, "--", "."]))?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "git checkout failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if request.confirm_skipped_files {
        for path in &affected {
            let target = worktree.join(path);
            if target.is_file() {
                std::fs::remove_file(&target)?;
            }
        }
    }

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
    let repository = workspace
        .repository_for(&request.project_id)
        .ok_or_else(|| GitError::not_found("project repository is not known"))?;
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
