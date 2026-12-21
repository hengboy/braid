//! Unified diffs for a live worktree or a historical checkpoint, returned whole or paged.
//!
//! Checkpoint diffs are resolved against the shared project repository, so a diff stays readable
//! after the isolated worktree directory has been cleaned.

use std::path::{Path, PathBuf};

use braid_protocol::http::{DiffFilePatch, DiffFileSummary, PaginatedDiffResponse};

use crate::error::GitError;
use crate::{args, git_capture, git_succeeds, git_text, zlist};

/// The empty tree object every Git repository already contains.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// One diff request, independent of the transport that triggered it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRequest {
    /// Shared project repository root.
    pub project_root: PathBuf,
    /// Isolated worktree to diff; the project root is used when absent.
    pub worktree_path: Option<PathBuf>,
    /// Commit-ish the working tree is compared against.
    pub base_ref: Option<String>,
    /// Checkpoint identifier or fully qualified checkpoint ref.
    pub checkpoint_ref: Option<String>,
    /// Restrict the diff to one relative path.
    pub file_path: Option<String>,
    /// Maximum files in one response, or `None` for every remaining file from `cursor`.
    ///
    /// A supplied limit is clamped to at least one file, so a caller that wants one page of at
    /// most `n` files asks for `Some(n)` while the review surface omits it and reads the whole
    /// diff in one response.
    pub limit: Option<u32>,
    /// Zero-based file offset of the response.
    pub cursor: u64,
    /// Whether to render each page file's unified patch. Callers that only need the totals and
    /// file summaries (the session card's uncommitted line) set this to `false`, which skips the
    /// per-file Git invocation and keeps the response tiny.
    pub include_patches: bool,
}

/// Stateless diff service.
#[derive(Default)]
pub struct GitDiffService;

impl GitDiffService {
    /// Build a diff service.
    pub fn new() -> Self {
        Self
    }

    /// Produce one unified diff response.
    ///
    /// Every Git read is blocking, so the response is built on the blocking pool instead of
    /// holding an async worker: a diff over a large checkout can take far longer than a reactor
    /// tick.
    pub async fn diff(&self, request: DiffRequest) -> Result<PaginatedDiffResponse, GitError> {
        tokio::task::spawn_blocking(move || diff_page(&request))
            .await
            .map_err(|error| {
                GitError::new(
                    braid_protocol::error::ErrorCode::Internal,
                    format!("diff worker failed: {error}"),
                )
            })?
    }
}

/// Build one diff response synchronously; callers reach it through the blocking pool.
fn diff_page(request: &DiffRequest) -> Result<PaginatedDiffResponse, GitError> {
    let limit = request.limit.map(|limit| limit.max(1) as usize);
    if let Some(file_path) = &request.file_path {
        validate_file_path(file_path)?;
    }
    if let Some(base_ref) = &request.base_ref {
        validate_ref_like(base_ref)?;
    }
    if request.base_ref.is_some() && request.checkpoint_ref.is_some() {
        return Err(GitError::validation(
            "base_ref and checkpoint_ref are mutually exclusive",
        ));
    }

    let mut files;
    let mut patches = Vec::new();
    let total;
    let total_additions;
    let total_deletions;
    if let Some(checkpoint_ref) = &request.checkpoint_ref {
        validate_checkpoint_ref(checkpoint_ref)?;
        let repository = canonical_repository(&request.project_root)?;
        let commit = resolve_checkpoint(&repository, checkpoint_ref)?;
        let parent = git_text(
            &repository,
            &args(&["rev-parse", "--verify", &format!("{commit}^")]),
        )
        .unwrap_or_else(|_| EMPTY_TREE.to_owned());
        files = numstat(
            &repository,
            &args(&["diff", "--numstat", "-z", &parent, &commit]),
        )?;
        if let Some(file_path) = &request.file_path {
            files.retain(|file| &file.path == file_path);
        }
        sort_and_dedupe(&mut files);
        total = files.len();
        (total_additions, total_deletions) = line_totals(&files);
        let page = paginate(&files, limit, request.cursor);
        if request.include_patches {
            for file in page {
                let patch = git_capture(
                    &repository,
                    &args(&[
                        "diff",
                        "--no-color",
                        "-U3",
                        &parent,
                        &commit,
                        "--",
                        &file.path,
                    ]),
                )?;
                patches.push(DiffFilePatch {
                    path: file.path.clone(),
                    patch: String::from_utf8_lossy(&patch.stdout).into_owned(),
                });
            }
        }
        files = page.to_vec();
    } else {
        let worktree = request
            .worktree_path
            .clone()
            .unwrap_or_else(|| request.project_root.clone());
        let worktree = canonical_repository(&worktree)?;
        reject_live_diff_while_operation_in_progress(&worktree)?;
        let head_before = live_head(&worktree);
        let base = match &request.base_ref {
            Some(base_ref) => resolve_commit(&worktree, base_ref)?,
            None => head_before.clone().unwrap_or_else(|| EMPTY_TREE.to_owned()),
        };
        files = numstat(&worktree, &args(&["diff", "--numstat", "-z", &base]))?;
        reject_live_diff_while_operation_in_progress(&worktree)?;

        let mut untracked = Vec::new();
        if request.base_ref.is_none() {
            for path in zlist(&git_capture(
                &worktree,
                &args(&["ls-files", "--others", "--exclude-standard", "-z"]),
            )?)? {
                if let Some(file_path) = &request.file_path
                    && &path != file_path
                {
                    continue;
                }
                untracked.push(path);
            }
        }
        if let Some(file_path) = &request.file_path {
            files.retain(|file| &file.path == file_path);
        }
        let untracked = untracked.into_iter().collect::<Vec<_>>();
        for path in &untracked {
            let absolute = worktree.join(path);
            let content = std::fs::read_to_string(&absolute).unwrap_or_default();
            files.push(ChangedFile {
                path: path.clone(),
                additions: content.lines().count() as u32,
                deletions: 0,
            });
        }
        sort_and_dedupe(&mut files);
        total = files.len();
        (total_additions, total_deletions) = line_totals(&files);
        let page = paginate(&files, limit, request.cursor);
        if request.include_patches {
            for file in page {
                let patch = if untracked.contains(&file.path) {
                    new_file_patch(&file.path, &worktree.join(&file.path))
                } else {
                    let output = git_capture(
                        &worktree,
                        &args(&["diff", "--no-color", "-U3", &base, "--", &file.path]),
                    )?;
                    String::from_utf8_lossy(&output.stdout).into_owned()
                };
                patches.push(DiffFilePatch {
                    path: file.path.clone(),
                    patch,
                });
            }
        }
        reject_live_diff_while_operation_in_progress(&worktree)?;
        if live_head(&worktree) != head_before {
            return Err(GitError::invalid_state(
                "a live diff is unavailable while repository HEAD is changing",
            ));
        }
        files = page.to_vec();
    }

    let end = request.cursor as usize + files.len();
    let has_more = end < total;
    Ok(PaginatedDiffResponse {
        files: files.iter().map(ChangedFile::summary).collect(),
        patches,
        next_cursor: has_more.then(|| end.to_string()),
        has_more,
        total_files: Some(total as u32),
        total_additions: Some(total_additions),
        total_deletions: Some(total_deletions),
    })
}

#[derive(Clone, Debug)]
struct ChangedFile {
    path: String,
    additions: u32,
    deletions: u32,
}

impl ChangedFile {
    fn summary(&self) -> DiffFileSummary {
        DiffFileSummary {
            path: self.path.clone(),
            additions: self.additions,
            deletions: self.deletions,
        }
    }
}

fn paginate(files: &[ChangedFile], limit: Option<usize>, cursor: u64) -> &[ChangedFile] {
    let start = cursor as usize;
    if start >= files.len() {
        return &[];
    }
    let end = match limit {
        Some(limit) => start.saturating_add(limit).min(files.len()),
        None => files.len(),
    };
    &files[start..end]
}

fn sort_and_dedupe(files: &mut Vec<ChangedFile>) {
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files.dedup_by(|left, right| left.path == right.path);
}

/// Whole-diff added and removed line counts across every changed file.
fn line_totals(files: &[ChangedFile]) -> (u32, u32) {
    files.iter().fold((0, 0), |(additions, deletions), file| {
        (additions + file.additions, deletions + file.deletions)
    })
}

/// Reject a live diff while the checkout is mid-merge, rebase, cherry-pick or revert.
///
/// Git updates the working tree before HEAD during a merge, so a live diff taken in that window
/// would report transient deletions and additions that never existed as a real change.
fn reject_live_diff_while_operation_in_progress(worktree: &Path) -> Result<(), GitError> {
    if crate::worktree::merge_in_progress(worktree)? {
        return Err(GitError::invalid_state(
            "a live diff is unavailable while a merge is in progress",
        ));
    }
    Ok(())
}

/// Current HEAD commit, or `None` when the repository has no commits yet.
fn live_head(worktree: &Path) -> Option<String> {
    git_text(worktree, &args(&["rev-parse", "--verify", "HEAD"])).ok()
}

fn numstat(dir: &Path, arguments: &[String]) -> Result<Vec<ChangedFile>, GitError> {
    let output = git_capture(dir, arguments)?;
    if !output.status.success() {
        return Err(GitError::git_unavailable(format!(
            "git diff failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let mut files = Vec::new();
    for record in output.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let record = String::from_utf8_lossy(record);
        let mut parts = record.splitn(3, '\t');
        let additions = parts.next().unwrap_or_default();
        let deletions = parts.next().unwrap_or_default();
        let path = parts.next().unwrap_or_default();
        if path.is_empty() {
            continue;
        }
        files.push(ChangedFile {
            path: path.to_owned(),
            additions: additions.parse().unwrap_or(0),
            deletions: deletions.parse().unwrap_or(0),
        });
    }
    Ok(files)
}

fn canonical_repository(path: &Path) -> Result<PathBuf, GitError> {
    let canonical = path
        .canonicalize()
        .map_err(|error| GitError::git_unavailable(format!("path is not usable: {error}")))?;
    if !git_succeeds(&canonical, &args(&["rev-parse", "--git-dir"])) {
        return Err(GitError::git_unavailable(format!(
            "not a Git workspace: {}",
            canonical.display()
        )));
    }
    Ok(canonical)
}

fn resolve_commit(repository: &Path, reference: &str) -> Result<String, GitError> {
    git_text(
        repository,
        &args(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ]),
    )
    .map_err(|_| GitError::not_found(format!("base ref does not exist: {reference}")))
}

fn resolve_checkpoint(repository: &Path, checkpoint_ref: &str) -> Result<String, GitError> {
    let reference = if checkpoint_ref.starts_with("refs/") {
        checkpoint_ref.to_owned()
    } else {
        let pattern = format!("refs/braid/checkpoints/*/{checkpoint_ref}");
        let output = git_capture(
            repository,
            &args(&["for-each-ref", "--format=%(refname)", &pattern]),
        )?;
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| {
                GitError::not_found(format!("checkpoint ref does not exist: {checkpoint_ref}"))
            })?
    };
    git_text(
        repository,
        &args(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{reference}^{{commit}}"),
        ]),
    )
    .map_err(|_| GitError::not_found(format!("checkpoint ref does not exist: {checkpoint_ref}")))
}

fn validate_file_path(file_path: &str) -> Result<(), GitError> {
    let path = Path::new(file_path);
    let invalid = file_path.is_empty()
        || file_path.starts_with('-')
        || file_path.contains('\0')
        || path.is_absolute()
        || path
            .components()
            .any(|component| component == std::path::Component::ParentDir);
    if invalid {
        return Err(GitError::validation(format!(
            "invalid diff file path: {file_path:?}"
        )));
    }
    Ok(())
}

fn validate_ref_like(reference: &str) -> Result<(), GitError> {
    let invalid = reference.is_empty()
        || reference.starts_with('-')
        || reference.contains("..")
        || reference.contains('\0')
        || reference
            .chars()
            .any(|character| character.is_control() || character.is_whitespace());
    if invalid {
        return Err(GitError::validation(format!(
            "invalid diff base ref: {reference:?}"
        )));
    }
    Ok(())
}

fn validate_checkpoint_ref(checkpoint_ref: &str) -> Result<(), GitError> {
    let invalid = checkpoint_ref.is_empty()
        || checkpoint_ref.starts_with('-')
        || checkpoint_ref.contains("..")
        || checkpoint_ref.contains('\0')
        || checkpoint_ref.chars().any(|character| {
            character.is_control()
                || character.is_whitespace()
                || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
        });
    if invalid {
        return Err(GitError::validation(format!(
            "invalid checkpoint ref: {checkpoint_ref:?}"
        )));
    }
    Ok(())
}

fn new_file_patch(path: &str, absolute: &Path) -> String {
    let content = std::fs::read_to_string(absolute).unwrap_or_default();
    let lines: Vec<&str> = content.lines().collect();
    let mut patch = format!(
        "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for line in lines {
        patch.push('+');
        patch.push_str(line);
        patch.push('\n');
    }
    patch
}
