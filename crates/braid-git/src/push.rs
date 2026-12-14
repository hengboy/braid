//! Read-only push observation: the commits a checkout's `HEAD` would push to its origin remote.

use std::path::Path;

use braid_protocol::http::{PushCommit, PushPreviewResponse};

use crate::{GitError, args, git_succeeds, git_text};

/// Field separator used between the per-commit fields of `git log --format`.
///
/// Git commit messages cannot contain NUL, so the separator survives an arbitrary subject.
const FIELD_SEPARATOR: char = '\0';

/// `HEAD` and commits-ahead observation of one checkout.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CheckoutProgress {
    /// Full `HEAD` sha, `None` for an unborn checkout.
    pub head: Option<String>,
    /// Full sha of the push compare base, `None` when no base resolves.
    pub base: Option<String>,
    /// `HEAD` commit subject, `None` when `HEAD` is unborn.
    pub subject: Option<String>,
    /// Commits in `base..HEAD`.
    pub ahead: u32,
}

/// Resolve a single ref in `root` to its full sha.
///
/// A ref Git cannot resolve reports `None`, so an unborn checkout or a missing remote ref reads as
/// absent instead of failing.
fn resolve_sha(root: &Path, reference: &str) -> Option<String> {
    let sha = git_text(
        root,
        &args(&["rev-parse", "--verify", "--quiet", reference]),
    )
    .ok()?;
    (!sha.is_empty()).then_some(sha)
}

/// Resolve the ref `branch` would push to, as a full sha.
///
/// The compare base is the branch's configured upstream, then `origin/<branch>`, then
/// `origin/HEAD`; the first ref that resolves wins. Only local refs are read, so the answer never
/// waits on the network.
fn resolve_base(root: &Path, branch: &str) -> Option<String> {
    let mut candidates = Vec::new();
    if !branch.is_empty() {
        candidates.push(format!("{branch}@{{upstream}}"));
        candidates.push(format!("origin/{branch}"));
    }
    candidates.push("origin/HEAD".to_owned());
    candidates
        .into_iter()
        .find_map(|candidate| resolve_sha(root, &candidate))
}

/// Count the commits in `base..HEAD`, saturating at the wire type's bound.
///
/// A count Git cannot parse is reported as nothing ahead instead of failing the read; an absurdly
/// large repository saturates at `u32::MAX`.
fn count_ahead(root: &Path, base: &str) -> u32 {
    git_text(
        root,
        &args(&["rev-list", "--count", &format!("{base}..HEAD")]),
    )
    .ok()
    .and_then(|text| text.parse::<u64>().ok())
    .map(|count| count.min(u64::from(u32::MAX)) as u32)
    .unwrap_or(0)
}

/// Observe `HEAD` and the commits ahead of the ref `branch` would push to.
///
/// The result is a stable, cheap snapshot built from local refs only. A checkout without `HEAD`
/// reports every field absent with nothing ahead.
pub fn checkout_progress(root: &Path, branch: &str) -> Result<CheckoutProgress, GitError> {
    let Some(head) = resolve_sha(root, "HEAD") else {
        return Ok(CheckoutProgress::default());
    };
    let base = resolve_base(root, branch);
    let subject = git_text(root, &args(&["log", "-1", "--format=%s", "HEAD"]))
        .ok()
        .filter(|subject| !subject.is_empty());
    let ahead = base
        .as_deref()
        .map(|base| count_ahead(root, base))
        .unwrap_or(0);
    Ok(CheckoutProgress {
        head: Some(head),
        base,
        subject,
        ahead,
    })
}

/// Compare `HEAD` in `root` with the ref `branch` would push to and return the commits ahead.
///
/// The compare base is the branch's configured upstream, then `origin/<branch>`, then
/// `origin/HEAD`; the first ref that resolves wins, and a checkout with no remote refs reports
/// nothing ahead. Only local refs are read, so the answer never waits on the network.
pub fn push_preview(
    root: &Path,
    branch: &str,
    limit: usize,
) -> Result<PushPreviewResponse, GitError> {
    let empty = || PushPreviewResponse {
        branch: branch.to_owned(),
        ahead: 0,
        commits: Vec::new(),
        has_more: false,
    };
    if !git_succeeds(root, &args(&["rev-parse", "--verify", "--quiet", "HEAD"])) {
        return Ok(empty());
    }
    let Some(base) = resolve_base(root, branch) else {
        return Ok(empty());
    };
    let ahead = count_ahead(root, &base);

    // One extra row is requested so the response can report that more commits are ahead than the
    // page lists.
    let max = limit.saturating_add(1);
    let listing = git_text(
        root,
        &args(&[
            "log",
            &format!("-n{max}"),
            "--format=%h%x00%s%x00%ct",
            &format!("{base}..HEAD"),
        ]),
    )?;
    let mut commits = Vec::new();
    let mut has_more = false;
    for line in listing.lines().filter(|line| !line.is_empty()) {
        if commits.len() >= limit {
            has_more = true;
            break;
        }
        let mut fields = line.splitn(3, FIELD_SEPARATOR);
        let (Some(sha), Some(subject), Some(seconds)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let committed_at = seconds
            .trim()
            .parse::<i64>()
            .unwrap_or(0)
            .saturating_mul(1000);
        commits.push(PushCommit {
            sha: sha.to_owned(),
            subject: subject.to_owned(),
            committed_at,
        });
    }

    Ok(PushPreviewResponse {
        branch: branch.to_owned(),
        ahead,
        commits,
        has_more,
    })
}
