//! Gitignored bootstrap entries materialized into a freshly created worktree.
//!
//! Copy entries are independent copies from the project's primary checkout, shared directories
//! become symlinks to that checkout, and every skipped entry carries a reason instead of failing
//! the worktree creation. Total copied bytes, entries and symlink targets are bounded.

use std::path::{Path, PathBuf};

use braid_core::ports::{WorktreeBootstrapOutcome, WorktreeBootstrapRequest};
use braid_protocol::domain::WorktreeBootstrapSkipped as WireSkipped;

use crate::error::GitError;
use crate::{args, git_capture};

/// Total bytes one worktree bootstrap may copy.
const MAX_BOOTSTRAP_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Total entries one worktree bootstrap may create.
const MAX_BOOTSTRAP_ENTRIES: usize = 50_000;

#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: u64,
}

impl Budget {
    fn claim_entry(&mut self) -> Result<(), String> {
        if self.entries >= MAX_BOOTSTRAP_ENTRIES {
            return Err(format!(
                "bootstrap entry cap of {MAX_BOOTSTRAP_ENTRIES} entries was reached"
            ));
        }
        self.entries += 1;
        Ok(())
    }

    fn claim_bytes(&mut self, bytes: u64) -> Result<(), String> {
        match self.bytes.checked_add(bytes) {
            Some(total) if total <= MAX_BOOTSTRAP_BYTES => {
                self.bytes = total;
                Ok(())
            }
            _ => Err(format!(
                "bootstrap byte cap of {MAX_BOOTSTRAP_BYTES} bytes was reached"
            )),
        }
    }
}

pub(crate) async fn materialize(
    request: WorktreeBootstrapRequest,
) -> Result<WorktreeBootstrapOutcome, GitError> {
    tokio::task::spawn_blocking(move || materialize_blocking(request))
        .await
        .map_err(|error| GitError::invalid_state(format!("bootstrap task failed: {error}")))?
}

fn materialize_blocking(
    request: WorktreeBootstrapRequest,
) -> Result<WorktreeBootstrapOutcome, GitError> {
    let primary = request.repository_root.canonicalize().map_err(|error| {
        GitError::invalid_state(format!(
            "primary checkout `{}` is not resolvable: {error}",
            request.repository_root.display()
        ))
    })?;
    if !primary.is_dir() {
        return Err(GitError::invalid_state(format!(
            "primary checkout `{}` is not a directory",
            request.repository_root.display()
        )));
    }
    let worktree = request.worktree_path.canonicalize().map_err(|error| {
        GitError::invalid_state(format!(
            "worktree checkout `{}` is not resolvable: {error}",
            request.worktree_path.display()
        ))
    })?;
    if !worktree.is_dir() {
        return Err(GitError::invalid_state(format!(
            "worktree checkout `{}` is not a directory",
            request.worktree_path.display()
        )));
    }

    let mut outcome = WorktreeBootstrapOutcome::default();
    let mut budget = Budget::default();

    for raw in &request.copy {
        let relative = match braid_core::trust::validate_worktree_path(raw) {
            Ok(relative) => relative,
            Err(reason) => {
                push_skip(&mut outcome, raw, reason);
                continue;
            }
        };
        let source = primary.join(&relative);
        let destination = worktree.join(&relative);
        if let Some(reason) = precheck_entry(&primary, &worktree, &relative, &source, &destination)
        {
            push_skip(&mut outcome, &relative, reason);
            continue;
        }
        let metadata = match std::fs::symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) => {
                push_skip(
                    &mut outcome,
                    &relative,
                    format!("source entry could not be read: {error}"),
                );
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            match std::fs::canonicalize(&source) {
                Ok(target) if target.starts_with(&primary) => {}
                _ => {
                    push_skip(
                        &mut outcome,
                        &relative,
                        "symbolic link escapes the primary checkout".to_owned(),
                    );
                    continue;
                }
            }
        }
        if let Some(parent) = destination.parent()
            && let Err(reason) = ensure_destination_parent(&worktree, parent)
        {
            push_skip(&mut outcome, &relative, reason);
            continue;
        }
        match copy_entry(
            &primary,
            &worktree,
            &source,
            &destination,
            &relative,
            &mut budget,
            &mut outcome,
        ) {
            Ok(()) => outcome.copied.push(relative),
            Err(reason) => {
                remove_path(&destination);
                push_skip(&mut outcome, &relative, reason);
            }
        }
    }

    for raw in &request.shared_directories {
        let relative = match braid_core::trust::validate_worktree_path(raw) {
            Ok(relative) => relative,
            Err(reason) => {
                push_skip(&mut outcome, raw, reason);
                continue;
            }
        };
        let source = primary.join(&relative);
        let destination = worktree.join(&relative);
        if let Some(reason) = precheck_entry(&primary, &worktree, &relative, &source, &destination)
        {
            push_skip(&mut outcome, &relative, reason);
            continue;
        }
        let metadata = match std::fs::symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) => {
                push_skip(
                    &mut outcome,
                    &relative,
                    format!("source entry could not be read: {error}"),
                );
                continue;
            }
        };
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            push_skip(
                &mut outcome,
                &relative,
                "shared entry is not a directory".to_owned(),
            );
            continue;
        }
        if let Err(reason) = budget.claim_entry() {
            push_skip(&mut outcome, &relative, reason);
            continue;
        }
        if let Some(parent) = destination.parent()
            && let Err(reason) = ensure_destination_parent(&worktree, parent)
        {
            push_skip(&mut outcome, &relative, reason);
            continue;
        }
        match symlink_directory(&source, &destination) {
            Ok(()) => outcome.linked.push(relative),
            Err(error) => {
                remove_path(&destination);
                push_skip(
                    &mut outcome,
                    &relative,
                    format!("shared directory link could not be created: {error}"),
                );
            }
        }
    }

    if !outcome.linked.is_empty() {
        ignore_shared_paths(&worktree, &outcome.linked);
    }

    Ok(outcome)
}

/// Adds shared-directory links to the worktree's local Git exclude file.
///
/// A repository commonly ignores `node_modules/` with a trailing slash, which does not match a
/// top-level symlink of the same name; without this local exclude the shared link shows up as an
/// untracked change and makes every new worktree look dirty.
fn ignore_shared_paths(worktree: &Path, linked: &[String]) {
    let Ok(output) = git_capture(
        worktree,
        &args(&["rev-parse", "--git-path", "info/exclude"]),
    ) else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if raw.is_empty() {
        return;
    }
    let exclude_path = if Path::new(&raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        worktree.join(raw)
    };
    if let Some(parent) = exclude_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut content = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    let mut changed = false;
    for path in linked {
        let pattern = format!("/{}", path.trim_start_matches('/'));
        if !content.lines().any(|line| line.trim() == pattern) {
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str(&pattern);
            content.push('\n');
            changed = true;
        }
    }
    if changed {
        let _ = std::fs::write(&exclude_path, content);
    }
}

fn push_skip(outcome: &mut WorktreeBootstrapOutcome, path: &str, reason: String) {
    outcome.skipped.push(WireSkipped {
        path: path.to_owned(),
        reason,
    });
}

/// Shared checks before either a copy or a shared link is materialized.
fn precheck_entry(
    primary: &Path,
    worktree: &Path,
    relative: &str,
    source: &Path,
    destination: &Path,
) -> Option<String> {
    let metadata = match std::fs::symlink_metadata(source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Some("source entry does not exist".to_owned());
        }
        Err(error) => return Some(format!("source entry could not be read: {error}")),
    };
    let _ = metadata;
    match std::fs::canonicalize(source) {
        Ok(resolved) if resolved.starts_with(primary) => {}
        Ok(_) => {
            return Some(
                "source entry escapes the primary checkout and was not followed".to_owned(),
            );
        }
        Err(error) => {
            return Some(format!("source entry could not be resolved: {error}"));
        }
    }
    if is_tracked(primary, relative) {
        return Some("entry is tracked by Git".to_owned());
    }
    match is_gitignored(primary, relative) {
        Ok(true) => {}
        Ok(false) => return Some("entry is not gitignored".to_owned()),
        Err(error) => return Some(format!("Git ignore check failed: {error}")),
    }
    if !destination_inside(worktree, destination) {
        return Some("destination escapes the worktree".to_owned());
    }
    if std::fs::symlink_metadata(destination).is_ok() {
        return Some("destination already exists".to_owned());
    }
    None
}

fn destination_inside(worktree: &Path, destination: &Path) -> bool {
    destination.starts_with(worktree)
}

fn ensure_destination_parent(worktree: &Path, parent: &Path) -> Result<(), String> {
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("destination parent could not be created: {error}"))?;
    let canonical = parent
        .canonicalize()
        .map_err(|error| format!("destination parent is not resolvable: {error}"))?;
    if !canonical.starts_with(worktree) {
        return Err("destination parent escapes the worktree".to_owned());
    }
    Ok(())
}

fn is_tracked(primary: &Path, relative: &str) -> bool {
    let listing = args(&["ls-files", "--error-unmatch", "--", relative]);
    matches!(git_capture(primary, &listing), Ok(output) if output.status.success())
}

fn is_gitignored(primary: &Path, relative: &str) -> Result<bool, GitError> {
    let check = args(&["check-ignore", "-q", "--", relative]);
    let output = git_capture(primary, &check)?;
    Ok(output.status.success())
}

fn copy_entry(
    primary: &Path,
    worktree: &Path,
    source: &Path,
    destination: &Path,
    relative: &str,
    budget: &mut Budget,
    outcome: &mut WorktreeBootstrapOutcome,
) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(source)
        .map_err(|error| format!("source entry could not be read: {error}"))?;
    if metadata.file_type().is_symlink() {
        let target = std::fs::canonicalize(source)
            .map_err(|_| "symbolic link does not resolve".to_owned())?;
        if !target.starts_with(primary) {
            return Err("symbolic link escapes the primary checkout".to_owned());
        }
        budget.claim_entry()?;
        symlink_entry(&target, destination, metadata_is_dir(&target))
            .map_err(|error| format!("symbolic link could not be copied: {error}"))?;
        return Ok(());
    }
    if metadata.is_dir() {
        budget.claim_entry()?;
        std::fs::create_dir(destination)
            .map_err(|error| format!("directory could not be created: {error}"))?;
        let mut children: Vec<_> = std::fs::read_dir(source)
            .map_err(|error| format!("directory could not be read: {error}"))?
            .filter_map(Result::ok)
            .collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let name = child.file_name();
            let child_relative = format!("{relative}/{}", name.to_string_lossy());
            if name.to_string_lossy().eq_ignore_ascii_case(".git") {
                push_skip(
                    outcome,
                    &child_relative,
                    "nested .git directory is not copied".to_owned(),
                );
                continue;
            }
            let child_source = child.path();
            let child_destination = destination.join(&name);
            copy_entry(
                primary,
                worktree,
                &child_source,
                &child_destination,
                &child_relative,
                budget,
                outcome,
            )?;
        }
        return Ok(());
    }
    if metadata.is_file() {
        budget.claim_entry()?;
        budget.claim_bytes(metadata.len())?;
        let destination_inside = destination.starts_with(worktree);
        if !destination_inside {
            return Err("destination escapes the worktree".to_owned());
        }
        std::fs::copy(source, destination)
            .map_err(|error| format!("file could not be copied: {error}"))?;
        return Ok(());
    }
    Err("unsupported file type".to_owned())
}

fn metadata_is_dir(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

#[cfg(unix)]
fn symlink_entry(target: &Path, destination: &Path, _is_dir: bool) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, destination)
}

#[cfg(windows)]
fn symlink_entry(target: &Path, destination: &Path, is_dir: bool) -> std::io::Result<()> {
    if is_dir {
        std::os::windows::fs::symlink_dir(target, destination)
    } else {
        std::os::windows::fs::symlink_file(target, destination)
    }
}

#[cfg(unix)]
fn symlink_directory(target: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, destination)
}

#[cfg(windows)]
fn symlink_directory(target: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(target, destination)
}

fn remove_path(path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            let _ = std::fs::remove_dir_all(path);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(path);
        }
        Err(_) => {}
    }
}
