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
use crate::worktree::{GitWorkspace, common_dir, initialized_submodules, main_checkout_root};
use crate::{args, git_capture, git_capture_env, git_capture_input, git_text, zlist};

/// Remove the temporary index at the end of the operation, whatever the outcome.
struct TemporaryIndex(PathBuf);

impl Drop for TemporaryIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const SUBMODULE_CHECKPOINT_MARKER: &str = "braid-checkpoint-submodules:";

async fn update_checkpoint_ref(
    repository: &Path,
    git_ref: &str,
    commit_sha: &str,
) -> Result<(), GitError> {
    with_lock_retry(|| {
        let output = git_capture(repository, &args(&["update-ref", git_ref, commit_sha]))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(GitError::git_unavailable(format!(
                "git update-ref failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )))
        }
    })
    .await
}

/// Capture one checkout's tracked and untracked work in a synthetic commit object.
///
/// The checkout's real index is never modified: a throw-away index copy holds the captured work.
fn snapshot_repository(
    worktree: &Path,
    max_file_bytes: u64,
    max_untracked: u64,
    message: &str,
) -> Result<(String, Vec<String>), GitError> {
    let index_path = git_text(
        worktree,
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
        worktree,
        &args(&[
            "ls-files",
            "--cached",
            "--modified",
            "--exclude-standard",
            "-z",
        ]),
    )?)?;
    let untracked = zlist(&git_capture(
        worktree,
        &args(&["ls-files", "--others", "--exclude-standard", "-z"]),
    )?)?;

    let mut skipped = BTreeSet::new();
    for path in nested_git_paths(worktree) {
        skipped.insert(path);
    }
    let mut included = Vec::new();
    for path in &tracked {
        if excluded_path(path, worktree, max_file_bytes) {
            skipped.insert(path.clone());
        } else {
            included.push(path.clone());
        }
    }
    // An excess of untracked files makes the snapshot fail safe: none are captured, and every path
    // is reported so the caller can warn about the omitted work.
    let untracked_fits = untracked.len() as u64 <= max_untracked;
    for path in &untracked {
        if !untracked_fits || excluded_path(path, worktree, max_file_bytes) {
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
            worktree,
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
            worktree,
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

    let tree_output = git_capture_env(worktree, &args(&["write-tree"]), &environment)?;
    if !tree_output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "git write-tree failed: {}",
            String::from_utf8_lossy(&tree_output.stderr).trim()
        )));
    }
    let tree = String::from_utf8_lossy(&tree_output.stdout)
        .trim()
        .to_owned();

    let mut commit = crate::identity_overrides(worktree);
    commit.extend(args(&["commit-tree", &tree]));
    if let Ok(head) = git_text(worktree, &args(&["rev-parse", "HEAD"]))
        && !head.is_empty()
    {
        commit.extend(args(&["-p", &head]));
    }
    commit.extend(args(&["-m", message]));
    let commit_sha = git_text(worktree, &commit)?;
    Ok((commit_sha, skipped.into_iter().collect()))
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
    let main_root = main_checkout_root(&common)?;
    workspace.remember_repository(&request.project_id, &main_root);

    let git_ref = format!(
        "refs/braid/checkpoints/{}/{}",
        request.thread_id, request.checkpoint_id
    );

    let mut skipped = BTreeSet::new();
    let mut submodule_entries: Vec<(String, String)> = Vec::new();
    for submodule in initialized_submodules(&worktree, &main_root)? {
        let sub_worktree = worktree.join(&submodule.path);
        if !sub_worktree.is_dir() || !sub_worktree.join(".git").exists() {
            continue;
        }
        let (sub_commit, sub_skipped) = snapshot_repository(
            &sub_worktree,
            request.max_file_bytes,
            request.max_untracked,
            "braid checkpoint snapshot",
        )
        .map_err(|error| {
            GitError::new(
                error.code(),
                format!("submodule `{}`: {}", submodule.path, error.message()),
            )
        })?;
        update_checkpoint_ref(&sub_worktree, &git_ref, &sub_commit).await?;
        for path in sub_skipped {
            skipped.insert(format!("{}/{}", submodule.path, path));
        }
        submodule_entries.push((submodule.path, sub_commit));
    }

    let mut message = "braid checkpoint snapshot".to_owned();
    if !submodule_entries.is_empty() {
        message.push_str("\n\n");
        message.push_str(SUBMODULE_CHECKPOINT_MARKER);
        message.push('\n');
        for (path, commit) in &submodule_entries {
            message.push_str(&format!("{commit} {path}\n"));
        }
    }
    let (commit_sha, parent_skipped) = snapshot_repository(
        &worktree,
        request.max_file_bytes,
        request.max_untracked,
        &message,
    )?;
    skipped.extend(parent_skipped);
    update_checkpoint_ref(&worktree, &git_ref, &commit_sha).await?;

    Ok(CheckpointSnapshot {
        git_ref,
        commit_sha,
        skipped_files: skipped.into_iter().collect(),
    })
}

/// One repository checkout whose files belong to a checkpoint.
struct CheckpointRestoreTarget {
    dir: PathBuf,
    commit: String,
    /// Prefix prepended to local paths when reporting skipped files (empty for the root checkout).
    prefix: String,
    /// Skipped paths that belong to this checkout, relative to `dir`.
    skipped: Vec<String>,
}

fn parse_submodule_checkpoint_map(
    worktree: &Path,
    commit: &str,
) -> Result<Vec<(String, String)>, GitError> {
    let message = git_text(worktree, &args(&["show", "-s", "--format=%B", commit]))?;
    let mut entries = Vec::new();
    let mut in_section = false;
    for line in message.lines() {
        if line.trim() == SUBMODULE_CHECKPOINT_MARKER {
            in_section = true;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((commit_sha, path)) = line.split_once(' ') else {
            continue;
        };
        let commit_sha = commit_sha.trim();
        let path = path.trim();
        let path_ref = Path::new(path);
        let safe = !path.is_empty()
            && !path_ref.is_absolute()
            && path_ref
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)));
        if !safe || commit_sha.is_empty() {
            continue;
        }
        entries.push((path.to_owned(), commit_sha.to_owned()));
    }
    Ok(entries)
}

fn submodule_path_contains(submodule_path: &str, path: &str) -> bool {
    path == submodule_path
        || path
            .strip_prefix(submodule_path)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn affected_paths_in_target(
    target: &CheckpointRestoreTarget,
    max_file_bytes: u64,
) -> Result<Vec<String>, GitError> {
    let snapshot_sizes = tree_sizes(&target.dir, &target.commit)?;
    let protected = ProtectedPaths::scan(&target.dir)?;
    let current = current_files(&target.dir)?;

    // A path is affected only when the restore could reach it: a path the snapshot omitted for its
    // own circuit breakers, or a file that now exceeds the capture limit. A snapshot cannot restore
    // content it never captured, so an affected path absent from the target tree stays on disk.
    let mut affected = BTreeSet::new();
    for path in &target.skipped {
        if !protected.contains(path) {
            affected.insert(path.clone());
        }
    }
    for path in current.iter().chain(snapshot_sizes.keys()) {
        if protected.contains(path) {
            continue;
        }
        let oversized_on_disk = std::fs::metadata(target.dir.join(path))
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() > max_file_bytes);
        let oversized_in_snapshot = snapshot_sizes
            .get(path)
            .is_some_and(|size| *size > max_file_bytes);
        if oversized_on_disk || oversized_in_snapshot {
            affected.insert(path.clone());
        }
    }
    Ok(affected.into_iter().collect())
}

fn restore_target_files(
    target: &CheckpointRestoreTarget,
    affected: &[String],
) -> Result<(), GitError> {
    let snapshot_sizes = tree_sizes(&target.dir, &target.commit)?;
    let protected = ProtectedPaths::scan(&target.dir)?;
    let current = current_files(&target.dir)?;
    write_snapshot_tree(&target.dir, &target.commit)?;
    // Everything the target tree does not contain and that is neither protected nor an affected
    // skipped path was added after the snapshot, so it is removed; a skipped path is never deleted.
    let mut removed = Vec::new();
    for path in &current {
        if snapshot_sizes.contains_key(path) || protected.contains(path) || affected.contains(path)
        {
            continue;
        }
        let destination = target.dir.join(path);
        let Ok(metadata) = std::fs::symlink_metadata(&destination) else {
            continue;
        };
        if metadata.is_dir() {
            continue;
        }
        std::fs::remove_file(&destination)?;
        removed.push(path.clone());
    }
    prune_emptied_directories(&target.dir, &removed)?;
    Ok(())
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

    let submodule_entries = parse_submodule_checkpoint_map(&worktree, &commit)?;
    let submodule_paths: Vec<&str> = submodule_entries
        .iter()
        .map(|(path, _)| path.as_str())
        .collect();
    let mut targets = Vec::new();
    let parent_skipped: Vec<String> = request
        .skipped_files
        .iter()
        .filter(|path| {
            !submodule_paths
                .iter()
                .any(|sub_path| submodule_path_contains(sub_path, path))
        })
        .cloned()
        .collect();
    targets.push(CheckpointRestoreTarget {
        dir: worktree.clone(),
        commit: commit.clone(),
        prefix: String::new(),
        skipped: parent_skipped,
    });
    for (path, sub_commit) in submodule_entries {
        let sub_dir = worktree.join(&path);
        if !sub_dir.is_dir() {
            return Err(GitError::not_found(format!(
                "checkpoint submodule checkout does not exist: {}",
                sub_dir.display()
            )));
        }
        let verified = git_text(
            &sub_dir,
            &args(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{sub_commit}^{{commit}}"),
            ]),
        )
        .map_err(|_| GitError::not_found("checkpoint submodule commit does not exist"))?;
        let prefix = format!("{path}/");
        let skipped = request
            .skipped_files
            .iter()
            .filter_map(|skipped| skipped.strip_prefix(&prefix).map(str::to_owned))
            .collect();
        targets.push(CheckpointRestoreTarget {
            dir: sub_dir,
            commit: verified,
            prefix: path,
            skipped,
        });
    }

    let mut affected_full = Vec::new();
    let mut affected_by_target = Vec::with_capacity(targets.len());
    for target in &targets {
        let affected = affected_paths_in_target(target, request.max_file_bytes)?;
        for path in &affected {
            if target.prefix.is_empty() {
                affected_full.push(path.clone());
            } else {
                affected_full.push(format!("{}/{path}", target.prefix));
            }
        }
        affected_by_target.push(affected);
    }

    if !affected_full.is_empty() && !request.confirm_skipped_files {
        return Ok(CheckpointRestoreOutcome {
            affected_skipped_files: affected_full,
            requires_confirmation: true,
        });
    }

    for (target, affected) in targets.iter().zip(affected_by_target.iter()) {
        restore_target_files(target, affected)?;
    }

    Ok(CheckpointRestoreOutcome {
        affected_skipped_files: affected_full,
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
    .await?;
    // Submodule repositories hold the same checkpoint ref for their captured worktrees.
    if let Ok(submodules) = initialized_submodules(&repository, &repository) {
        for submodule in submodules {
            let _ = git_capture(
                &submodule.main,
                &args(&["update-ref", "-d", &request.git_ref]),
            );
        }
    }
    Ok(())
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

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default()
}
