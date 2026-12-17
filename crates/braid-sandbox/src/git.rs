//! Worktree Git metadata boundaries.
//!
//! A worktree's `.git` is a file pointing at `<main>/.git/worktrees/<name>`, whose `commondir` file
//! points back at `<main>/.git`. Git needs both to answer `status`, `diff`, `commit` and merge:
//! the worktree's own gitdir and the shared object store, refs and logs are read-write, while the
//! shared `HEAD`, info, shallow metadata, `packed-refs` and config stay read-only. Everything that
//! could turn a read into code execution or a delayed escape stays closed: `hooks/` is never
//! readable, `config` and `config.worktree` are never writable, sibling worktree metadata stays
//! outside the scope and the main repository working tree stays outside every grant.
//!
//! When `.git` cannot be parsed the whole layout is unavailable and the main repository is never
//! opened; the workspace itself keeps working.

use std::path::{Path, PathBuf};

use crate::paths::{RootSet, absolute};

#[derive(Debug, Default)]
pub(crate) struct GitFacts {
    /// `<main>/.git/worktrees/<name>`: read-write.
    pub(crate) worktree_gitdir: Option<RootSet>,
    /// Shared object store, refs and logs: read-write for commits, branch updates and merges.
    pub(crate) shared_write: Vec<RootSet>,
    /// Shared `HEAD`, info, `packed-refs` and `shallow`: read-only.
    pub(crate) read_only: Vec<RootSet>,
    /// Paths that are readable but never writable (`config`, `config.worktree`).
    pub(crate) write_protected: Vec<RootSet>,
    /// `hooks/`: never readable, never writable.
    pub(crate) hard_deny: Vec<RootSet>,
}

pub(crate) fn parse(workspace_root: &Path) -> GitFacts {
    let dot_git = workspace_root.join(".git");
    // A plain repository keeps its whole `.git` directory inside the workspace, which already
    // carries the write protection for `hooks` and `config`.
    if !std::fs::metadata(&dot_git).is_ok_and(|metadata| metadata.is_file()) {
        return GitFacts::default();
    }
    let Ok(contents) = std::fs::read_to_string(&dot_git) else {
        return GitFacts::default();
    };
    let Some(gitdir) = contents.lines().next().and_then(parse_indirection) else {
        return GitFacts::default();
    };
    let Some(gitdir) = resolve(workspace_root, &gitdir) else {
        return GitFacts::default();
    };

    let common = std::fs::read_to_string(gitdir.join("commondir"))
        .ok()
        .and_then(|text| text.lines().next().map(str::trim).map(PathBuf::from))
        .and_then(|path| resolve(&gitdir, &path))
        .unwrap_or_else(|| gitdir.clone());

    let mut facts = GitFacts {
        worktree_gitdir: RootSet::dir(&gitdir),
        ..GitFacts::default()
    };
    for path in [
        common.join("objects"),
        common.join("refs"),
        common.join("logs"),
    ] {
        if let Some(set) = RootSet::dir(&path) {
            facts.shared_write.push(set);
        }
    }
    if let Some(set) = RootSet::dir(&common.join("info")) {
        facts.read_only.push(set);
    }
    for path in [
        common.join("packed-refs"),
        common.join("HEAD"),
        common.join("shallow"),
    ] {
        if let Some(set) = RootSet::if_exists(&path, true) {
            facts.read_only.push(set);
        }
    }
    for path in [common.join("config"), common.join("config.worktree")] {
        if let Some(set) = RootSet::if_exists(&path, true) {
            facts.read_only.push(set.clone());
            facts.write_protected.push(set);
        }
    }
    // Hooks are code. The shared `hooks/` is a hard deny, and the worktree gitdir keeps the same
    // protection so a later `git init`-style hook directory cannot appear inside the writable area.
    for hooks in [common.join("hooks"), gitdir.join("hooks")] {
        if let Some(set) = RootSet::dir(&hooks) {
            facts.hard_deny.push(set);
        }
    }
    facts
}

/// `gitdir: <path>` — the first line of a worktree (or submodule) `.git` file.
fn parse_indirection(line: &str) -> Option<PathBuf> {
    let rest = line.trim().strip_prefix("gitdir:")?;
    let path = rest.trim();
    if path.is_empty() {
        return None;
    }
    Some(PathBuf::from(path))
}

/// Resolve a path written inside a git file, which is absolute or relative to its reader.
fn resolve(base: &Path, path: &Path) -> Option<PathBuf> {
    if path.is_absolute() {
        absolute(path)
    } else {
        absolute(&base.join(path))
    }
}
