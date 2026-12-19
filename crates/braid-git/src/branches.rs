//! Read-only local branch listing with a recency hint derived from local Git state.

use std::collections::HashMap;
use std::path::Path;

use crate::{GitError, args, git_succeeds, git_text};

/// Field separator used between the fields of one `for-each-ref` row.
///
/// Git ref names cannot contain NUL, so the separator survives any branch name.
const FIELD_SEPARATOR: char = '\0';

/// Ref prefix `refs/remotes/origin/HEAD` resolves to when it names the remote default branch.
const ORIGIN_REF_PREFIX: &str = "refs/remotes/origin/";

/// Reflog subject prefix Git records for a branch switch.
const CHECKOUT_SUBJECT_PREFIX: &str = "checkout: moving from ";

/// Upper bound on reflog entries read when inferring recent branch usage.
const REFLOG_LIMIT: &str = "2000";

/// One local branch of a repository together with its inferred last usage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalBranch {
    /// Short branch name, as Git prints it under `refs/heads/`.
    pub name: String,
    /// Whether this branch is the repository's default branch.
    pub is_default: bool,
    /// Last usage time in unix seconds, absent when no timestamp could be derived.
    pub last_used_at: Option<i64>,
    /// Where `last_used_at` came from: `"reflog"` or `"commit"`.
    pub last_used_source: &'static str,
}

/// Read the repository's default branch from `refs/remotes/origin/HEAD`.
///
/// A missing or malformed symref reports `None` so the caller falls back to the conventional
/// branch names.
fn origin_default_branch(root: &Path) -> Option<String> {
    let reference = git_text(root, &args(&["symbolic-ref", "refs/remotes/origin/HEAD"])).ok()?;
    let name = reference.strip_prefix(ORIGIN_REF_PREFIX)?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// The branch `HEAD` symbolically points at under `refs/heads/`.
///
/// A detached `HEAD` (`git symbolic-ref` fails) or a symbolic ref outside `refs/heads/` reports
/// `None`, so a detached checkout is never mistaken for a branch.
fn current_head_branch(root: &Path) -> Option<String> {
    let reference = git_text(root, &args(&["symbolic-ref", "-q", "HEAD"])).ok()?;
    let name = reference.strip_prefix("refs/heads/")?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// The most recent `checkout: moving from ... to <branch>` time of each branch, in unix seconds.
///
/// A missing reflog or an unreadable entry is treated as no history instead of failing the read,
/// because the committer date still answers a usable fallback.
fn reflog_checkout_times(root: &Path) -> HashMap<String, i64> {
    let Ok(listing) = git_text(
        root,
        &args(&[
            "reflog",
            "-n",
            REFLOG_LIMIT,
            "--date=unix",
            // `%gd` under `--date=unix` prints the reflog entry time (`HEAD@{<seconds>}`). The
            // commit date placeholders (`%at`/`%ct`) describe the pointed-to commit instead, so
            // two checkouts of one commit would share a timestamp.
            "--format=%gd%x00%gs",
            "HEAD",
        ]),
    ) else {
        return HashMap::new();
    };
    let mut times = HashMap::new();
    for line in listing.lines() {
        let Some((entry, subject)) = line.split_once(FIELD_SEPARATOR) else {
            continue;
        };
        let Some(seconds) = entry
            .strip_prefix("HEAD@{")
            .and_then(|rest| rest.strip_suffix('}'))
            .and_then(|seconds| seconds.parse::<i64>().ok())
        else {
            continue;
        };
        let Some(target) = subject
            .strip_prefix(CHECKOUT_SUBJECT_PREFIX)
            .and_then(|rest| rest.split_once(" to "))
            .map(|(_, target)| target)
        else {
            continue;
        };
        if target.is_empty() {
            continue;
        }
        let entry = times.entry(target.to_owned()).or_insert(seconds);
        if seconds > *entry {
            *entry = seconds;
        }
    }
    times
}

/// List the local branches of the Git repository at `root`.
///
/// Each branch reports its default-branch role and a last usage hint: the newest `checkout`
/// reflog entry naming the branch when one exists, otherwise its committer date. A directory that
/// is not a Git repository reports a [`GitError`]; an initialized repository with no commits
/// reports an empty list. Branches are returned in Git's ref order; callers decide presentation.
pub fn list_local_branches(root: &Path) -> Result<Vec<LocalBranch>, GitError> {
    if !git_succeeds(root, &args(&["rev-parse", "--git-dir"])) {
        return Err(GitError::git_unavailable(format!(
            "project root is not a Git repository: {}",
            root.display()
        )));
    }
    let listing = git_text(
        root,
        &args(&[
            "for-each-ref",
            "--format=%(refname:short)%00%(committerdate:unix)",
            "refs/heads/",
        ]),
    )?;
    let mut entries: Vec<(String, Option<i64>)> = Vec::new();
    for line in listing.lines().filter(|line| !line.is_empty()) {
        let mut fields = line.splitn(2, FIELD_SEPARATOR);
        let Some(name) = fields.next().filter(|name| !name.is_empty()) else {
            continue;
        };
        let committed_at = fields
            .next()
            .and_then(|seconds| seconds.trim().parse::<i64>().ok());
        entries.push((name.to_owned(), committed_at));
    }

    let default_branch = origin_default_branch(root)
        .filter(|name| entries.iter().any(|(entry, _)| entry == name))
        .or_else(|| {
            ["main", "master"]
                .into_iter()
                .find(|candidate| entries.iter().any(|(entry, _)| entry == candidate))
                .map(str::to_owned)
        })
        .or_else(|| {
            current_head_branch(root).filter(|name| entries.iter().any(|(entry, _)| entry == name))
        });
    let reflog_times = reflog_checkout_times(root);

    let branches = entries
        .into_iter()
        .map(|(name, committed_at)| {
            let is_default = default_branch.as_deref() == Some(name.as_str());
            let (last_used_at, last_used_source) = match reflog_times.get(&name) {
                Some(seconds) => (Some(*seconds), "reflog"),
                None => (committed_at, "commit"),
            };
            LocalBranch {
                name,
                is_default,
                last_used_at,
                last_used_source,
            }
        })
        .collect();
    Ok(branches)
}

/// Resolve the repository's default branch under the same priority as [`list_local_branches`].
///
/// `refs/remotes/origin/HEAD` wins when that branch exists locally, then local `main`, then local
/// `master`, then the current `HEAD` branch when it is a symbolic ref to a local branch. A
/// repository with no matching local branch reports `Ok(None)`; a non-repository still reports a
/// [`GitError`].
pub fn repository_default_branch(root: &Path) -> Result<Option<String>, GitError> {
    let branches = list_local_branches(root)?;
    Ok(branches
        .into_iter()
        .find(|branch| branch.is_default)
        .map(|branch| branch.name))
}
