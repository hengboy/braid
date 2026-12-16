//! Path normalization shared by the decision and both compilers.
//!
//! Every configured root is stored twice: the lexically normalized form the host handed in and the
//! canonical form the kernel sees. macOS makes the difference observable (`/var` really is
//! `/private/var`), so a policy that kept only one form would either deny a path the kernel allows
//! or, worse, allow a path the kernel resolves somewhere else.

use std::path::{Component, Path, PathBuf};

/// Lexically normalize an absolute path: drop `.`, resolve `..`, leave symlinks untouched.
///
/// Returns `None` for a relative path, and for a path whose `..` would climb above `/`.
pub(crate) fn absolute(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    if normalized.as_os_str().is_empty() {
        normalized.push("/");
    }
    Some(normalized)
}

/// The lexical form plus the resolved form when it differs, for one configured root.
///
/// The resolved form comes from [`resolve_canonical`], not from `canonicalize()` directly, so a root
/// that does not exist yet still carries the canonical spelling of its nearest existing ancestor.
pub(crate) fn forms(path: &Path) -> Vec<PathBuf> {
    let Some(lexical) = absolute(path) else {
        return Vec::new();
    };
    let mut forms = vec![lexical.clone()];
    if let Some(canonical) = resolve_canonical(&lexical)
        && canonical != lexical
    {
        forms.push(canonical);
    }
    forms
}

/// Resolve a request to the path the kernel would act on.
///
/// A path that does not exist yet (a new file, a not-yet-created session directory) canonicalizes
/// its nearest existing ancestor and re-attaches the remaining components, so the result stays in
/// the same spelling as the configured roots. `None` means fail closed: the path is a dangling
/// symlink, so neither the link nor the target can be trusted.
pub(crate) fn resolve_canonical(path: &Path) -> Option<PathBuf> {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&current) {
            let mut resolved = canonical;
            for name in tail.iter().rev() {
                resolved.push(name);
            }
            return Some(resolved);
        }
        if std::fs::symlink_metadata(&current)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return None;
        }
        tail.push(current.file_name()?.to_os_string());
        let parent = current.parent()?;
        if parent == current {
            return Some(path.to_path_buf());
        }
        current = parent.to_path_buf();
    }
}

/// A configured path set matched either exactly or as a subtree.
#[derive(Clone, Debug)]
pub(crate) struct RootSet {
    forms: Vec<PathBuf>,
    exact: bool,
}

impl RootSet {
    /// The path itself and everything beneath it.
    pub(crate) fn dir(path: &Path) -> Option<Self> {
        Self::new(path, false)
    }

    /// Only the path itself, never its children (`braid.db`, `packed-refs`, `$HOME`).
    pub(crate) fn exact(path: &Path) -> Option<Self> {
        Self::new(path, true)
    }

    /// A directory root, or a literal when the path is an existing regular file.
    pub(crate) fn any(path: &Path) -> Option<Self> {
        let is_file = std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file());
        Self::new(path, is_file)
    }

    /// The same set, or nothing when the path does not exist (git metadata that may be absent).
    pub(crate) fn if_exists(path: &Path, exact: bool) -> Option<Self> {
        if path.exists() {
            Self::new(path, exact)
        } else {
            None
        }
    }

    fn new(path: &Path, exact: bool) -> Option<Self> {
        let forms = forms(path);
        if forms.is_empty() {
            return None;
        }
        Some(Self { forms, exact })
    }

    pub(crate) fn matches(&self, path: &Path) -> bool {
        self.forms.iter().any(|form| {
            if self.exact {
                path == form.as_path()
            } else {
                path == form.as_path() || path.starts_with(form)
            }
        })
    }

    pub(crate) fn is_exact(&self) -> bool {
        self.exact
    }

    /// Lexical form first, canonical form second.
    pub(crate) fn all_forms(&self) -> &[PathBuf] {
        &self.forms
    }

    /// The form the host handed in, which is what a human-readable prompt should show.
    pub(crate) fn display(&self) -> &Path {
        self.forms
            .first()
            .map(PathBuf::as_path)
            .unwrap_or(Path::new(""))
    }
}

/// Push a subtree root, ignoring a relative or empty path.
pub(crate) fn push_dir(list: &mut Vec<RootSet>, path: &Path) {
    if let Some(set) = RootSet::dir(path) {
        push_unique(list, set);
    }
}

/// Push a literal path, ignoring a relative or empty path.
pub(crate) fn push_exact(list: &mut Vec<RootSet>, path: &Path) {
    if let Some(set) = RootSet::exact(path) {
        push_unique(list, set);
    }
}

/// Push a subtree when the path exists, or a literal for an existing regular file.
pub(crate) fn push_any(list: &mut Vec<RootSet>, path: &Path) {
    if let Some(set) = RootSet::any(path) {
        push_unique(list, set);
    }
}

pub(crate) fn push_unique(list: &mut Vec<RootSet>, set: RootSet) {
    if !list.iter().any(|existing| {
        existing.display() == set.display() && existing.is_exact() == set.is_exact()
    }) {
        list.push(set);
    }
}

/// Sorted, deduplicated `(path, is_directory_or_missing)` children of a directory.
pub(crate) fn children(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_rejects_relative_and_climb_above_root() {
        assert!(absolute(Path::new("a/b")).is_none());
        assert!(absolute(Path::new("/../etc/passwd")).is_none());
        assert_eq!(
            absolute(Path::new("/a/./b/../c")).unwrap(),
            PathBuf::from("/a/c")
        );
        assert_eq!(absolute(Path::new("/")).unwrap(), PathBuf::from("/"));
    }

    #[test]
    fn root_set_matches_subtree_and_literal() {
        let dir = RootSet::dir(Path::new("/tmp/root")).unwrap();
        assert!(dir.matches(Path::new("/tmp/root")));
        assert!(dir.matches(Path::new("/tmp/root/child")));
        assert!(!dir.matches(Path::new("/tmp/rooted")));
        let file = RootSet::exact(Path::new("/tmp/root/file")).unwrap();
        assert!(file.matches(Path::new("/tmp/root/file")));
        assert!(!file.matches(Path::new("/tmp/root/file/deeper")));
    }
}
