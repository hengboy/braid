//! Read-only directory browsing confined to the operator-configured project roots.
//!
//! A configured root may disappear or be replaced while the host runs, so every request
//! re-canonicalizes the roots and keeps only those that still resolve to a directory. Listing a
//! path requires it to be absolute, free of `..` components and, once canonicalized, inside one of
//! those roots; canonicalization resolves symlinks, so a link that escapes a root is refused rather
//! than followed.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use braid_protocol::http::{FsListEntry, FsListEntryKind, FsListResponse};

/// Longest project name a single directory segment may carry.
const MAX_PROJECT_NAME_CHARS: usize = 128;

/// Directory listings confined to a set of allowed roots.
pub struct FsSandbox {
    roots: Vec<PathBuf>,
}

/// Why a proposed project directory could not be validated or resolved for creation.
#[derive(Debug)]
pub enum CreatableTargetError {
    /// The requested project name is not a single usable directory segment.
    InvalidName(String),
    /// The requested default branch is not an acceptable single-branch Git ref.
    InvalidBranch(String),
    /// The requested project name would create a hidden directory, which project creation refuses.
    HiddenName,
    /// The parent or target lies outside the allowed roots, inside the host data directory, or
    /// behind an escaping symlink.
    Forbidden,
    /// The target directory already exists.
    Exists,
    /// The filesystem call failed for another reason.
    Io(std::io::Error),
}

/// Why a sandboxed listing was refused or could not be produced.
#[derive(Debug)]
pub enum FsSandboxError {
    /// The requested path is outside the allowed roots or contains `..`.
    Forbidden,
    /// No allowed root is usable, or the requested path does not name an existing directory.
    NotFound,
    /// The filesystem call failed for another reason.
    Io(std::io::Error),
}

/// Validate a project name as exactly one directory segment.
///
/// A name must be non-empty, at most 128 characters, not `.` or `..`, and free of `/`, `\`, NUL and
/// control characters, so joining it to a parent directory can never move the target elsewhere.
pub fn validate_project_name(name: &str) -> Result<(), CreatableTargetError> {
    if name.is_empty() || name.trim().is_empty() {
        return Err(CreatableTargetError::InvalidName(
            "name is required".to_owned(),
        ));
    }
    if name.chars().count() > MAX_PROJECT_NAME_CHARS {
        return Err(CreatableTargetError::InvalidName(format!(
            "name must be at most {MAX_PROJECT_NAME_CHARS} characters"
        )));
    }
    if name == "." || name == ".." {
        return Err(CreatableTargetError::InvalidName(
            "name must not be `.` or `..`".to_owned(),
        ));
    }
    if name
        .chars()
        .any(|character| matches!(character, '/' | '\\' | '\0'))
    {
        return Err(CreatableTargetError::InvalidName(
            "name must not contain a path separator or NUL".to_owned(),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(CreatableTargetError::InvalidName(
            "name must not contain control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Validate a default branch as a single-branch Git ref.
///
/// The value must be non-empty after trimming, must not start with `-` or `.`, must not end with
/// `.` or `.lock`, must not be the bare `@`, and must avoid every character and sequence Git refuses
/// in a ref. An internal `/` such as `feature/x` is a legal nested branch name, while a leading or
/// trailing `/` is refused. Every `/`-separated component must also be non-empty, must not start
/// with `.`, and must not end with the case-sensitive `.lock` suffix, so the value can be handed to
/// `git init -b` unchanged.
pub fn validate_project_branch(branch: &str) -> Result<(), CreatableTargetError> {
    let invalid = |message: &str| Err(CreatableTargetError::InvalidBranch(message.to_owned()));
    if branch.trim().is_empty() {
        return invalid("default_branch must not be blank");
    }
    if branch.starts_with('-') {
        return invalid("default_branch must not start with `-`");
    }
    if branch.starts_with('.') {
        return invalid("default_branch must not start with `.`");
    }
    if branch.ends_with('.') {
        return invalid("default_branch must not end with `.`");
    }
    if branch.ends_with(".lock") {
        return invalid("default_branch must not end with `.lock`");
    }
    if branch == "@" {
        return invalid("default_branch must not be `@`");
    }
    if branch.starts_with('/') {
        return invalid("default_branch must not start with `/`");
    }
    if branch.ends_with('/') {
        return invalid("default_branch must not end with `/`");
    }
    if branch.contains("..") || branch.contains("@{") {
        return invalid("default_branch must not contain `..` or `@{`");
    }
    if branch.chars().any(|character| {
        character.is_whitespace()
            || character.is_control()
            || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    }) {
        return invalid("default_branch must be a single Git branch name");
    }
    for component in branch.split('/') {
        if component.is_empty() {
            return invalid("default_branch must not contain an empty path component");
        }
        if component.starts_with('.') {
            return invalid("default_branch components must not start with `.`");
        }
        if component.ends_with(".lock") {
            return invalid("default_branch components must not end with `.lock`");
        }
    }
    Ok(())
}

impl FsSandbox {
    /// Build a sandbox over `roots`, as configured. Roots are resolved again per request.
    pub fn new(roots: Vec<PathBuf>) -> FsSandbox {
        FsSandbox { roots }
    }

    /// Resolve the directory `<parent>/<name>` that a request may create.
    ///
    /// The parent must be absolute and free of `..`, and its nearest existing ancestor is
    /// canonicalized so a symlink cannot carry the target elsewhere. Both the canonical parent and
    /// an already existing target must stay inside one of the allowed roots and outside `data_dir`,
    /// and a name starting with `.` is refused so a hidden directory is never created. The returned
    /// path is the canonical parent joined with `name`; an existing target answers
    /// [`CreatableTargetError::Exists`].
    pub fn resolve_creatable_target(
        &self,
        parent: &Path,
        name: &str,
        data_dir: &Path,
    ) -> Result<PathBuf, CreatableTargetError> {
        validate_project_name(name)?;
        if !parent.is_absolute()
            || parent
                .components()
                .any(|component| component == Component::ParentDir)
        {
            return Err(CreatableTargetError::Forbidden);
        }
        if name.starts_with('.') {
            return Err(CreatableTargetError::HiddenName);
        }
        let roots = self.eligible_roots();
        if roots.is_empty() {
            return Err(CreatableTargetError::Forbidden);
        }
        let data_dir = std::fs::canonicalize(data_dir).map_err(CreatableTargetError::Io)?;
        let canonical_parent = canonicalize_existing_ancestor(parent)?;
        if !roots.iter().any(|root| canonical_parent.starts_with(root))
            || canonical_parent.starts_with(&data_dir)
        {
            return Err(CreatableTargetError::Forbidden);
        }
        let target = canonical_parent.join(name);
        match std::fs::canonicalize(&target) {
            Ok(canonical) => {
                if !roots.iter().any(|root| canonical.starts_with(root))
                    || canonical.starts_with(&data_dir)
                {
                    return Err(CreatableTargetError::Forbidden);
                }
                Err(CreatableTargetError::Exists)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(target),
            Err(error) => Err(CreatableTargetError::Io(error)),
        }
    }

    /// List `path`, or the allowed roots themselves when `path` is absent or empty.
    ///
    /// One usable root lists that directory directly; several produce a virtual root whose
    /// entries are the roots themselves.
    pub fn list(&self, path: Option<&str>) -> Result<FsListResponse, FsSandboxError> {
        let roots = self.eligible_roots();
        if roots.is_empty() {
            return Err(FsSandboxError::NotFound);
        }
        match path {
            None | Some("") => list_roots(&roots),
            Some(requested) => list_path(&roots, requested),
        }
    }

    /// Resolve `requested` to its canonical directory inside an allowed root.
    ///
    /// The path must be absolute and free of `..`, and its canonical form must still be inside one
    /// of the roots, so a symlink that escapes a root is refused rather than followed. This is the
    /// same admission rule a directory listing uses, shared with callers that need the canonical
    /// path rather than the listing itself.
    pub fn resolve_directory(&self, requested: &str) -> Result<PathBuf, FsSandboxError> {
        let roots = self.eligible_roots();
        if roots.is_empty() {
            return Err(FsSandboxError::NotFound);
        }
        let canonical = canonical_inside(&roots, requested)?;
        if !canonical.is_dir() {
            return Err(FsSandboxError::NotFound);
        }
        Ok(canonical)
    }

    /// Canonicalize a file path confined to the static roots plus active session path grants.
    ///
    /// A granted file or directory extends the readable boundary for the session that owns the
    /// grant, so preview and external open agree with the scope the agent runs under.
    pub fn canonical_with_grants(
        &self,
        requested: &str,
        grants: &[braid_protocol::domain::SessionPathGrant],
    ) -> Result<PathBuf, FsSandboxError> {
        let requested_path = Path::new(requested);
        if !requested_path.is_absolute()
            || requested_path
                .components()
                .any(|component| component == Component::ParentDir)
        {
            return Err(FsSandboxError::Forbidden);
        }
        let canonical = std::fs::canonicalize(requested_path).map_err(map_io_error)?;
        let roots = self.eligible_roots();
        let in_root = roots.iter().any(|root| canonical.starts_with(root));
        let in_grant = grants.iter().any(|grant| {
            let path = Path::new(&grant.canonical_path);
            if grant.is_directory {
                canonical.starts_with(path)
            } else {
                canonical == path
            }
        });
        if !in_root && !in_grant {
            return Err(FsSandboxError::Forbidden);
        }
        Ok(canonical)
    }

    /// Canonicalize the configured roots and keep the directories that still exist.
    fn eligible_roots(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter_map(|root| std::fs::canonicalize(root).ok())
            .filter(|root| root.is_dir())
            .collect()
    }
}

/// List the roots themselves: one root as a directory listing, several as a virtual root.
fn list_roots(roots: &[PathBuf]) -> Result<FsListResponse, FsSandboxError> {
    let root_strings: Vec<String> = roots.iter().map(|root| path_text(root)).collect();
    if let [root] = roots {
        return Ok(FsListResponse {
            current_path: path_text(root),
            parent_path: None,
            roots: root_strings,
            entries: read_entries(root)?,
        });
    }
    let entries = roots
        .iter()
        .map(|root| FsListEntry {
            name: root_name(root),
            path: path_text(root),
            kind: FsListEntryKind::Directory,
        })
        .collect();
    Ok(FsListResponse {
        current_path: String::new(),
        parent_path: None,
        roots: root_strings,
        entries,
    })
}

/// List one absolute path after rejecting traversal and any path outside the roots.
fn list_path(roots: &[PathBuf], requested: &str) -> Result<FsListResponse, FsSandboxError> {
    let canonical = canonical_inside(roots, requested)?;
    let containing = roots
        .iter()
        .find(|root| canonical.starts_with(root))
        .ok_or(FsSandboxError::Forbidden)?;
    if !canonical.is_dir() {
        return Err(FsSandboxError::NotFound);
    }
    let parent_path = if canonical == *containing {
        None
    } else {
        canonical.parent().map(path_text)
    };
    Ok(FsListResponse {
        current_path: path_text(&canonical),
        parent_path,
        roots: roots.iter().map(|root| path_text(root)).collect(),
        entries: read_entries(&canonical)?,
    })
}

/// Canonicalize `requested` and confirm it stays inside one of `roots`.
///
/// A relative path or one carrying `..` is refused before touching the filesystem; a symlink is
/// resolved by canonicalization, so a link pointing outside a root is refused too.
fn canonical_inside(roots: &[PathBuf], requested: &str) -> Result<PathBuf, FsSandboxError> {
    let requested = Path::new(requested);
    if !requested.is_absolute()
        || requested
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(FsSandboxError::Forbidden);
    }
    let canonical = std::fs::canonicalize(requested).map_err(map_io_error)?;
    if !roots.iter().any(|root| canonical.starts_with(root)) {
        return Err(FsSandboxError::Forbidden);
    }
    Ok(canonical)
}

/// Canonicalize `path`, completing the parts that do not exist yet below its nearest ancestor.
///
/// A missing tail is appended to the canonical nearest existing ancestor, so a path that a request
/// may still create is validated against the real location of its parent. A chain that reaches the
/// filesystem root without finding an existing ancestor is refused.
fn canonicalize_existing_ancestor(path: &Path) -> Result<PathBuf, CreatableTargetError> {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        match std::fs::canonicalize(current) {
            Ok(canonical) => {
                let mut resolved = canonical;
                for part in missing.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let (Some(parent), Some(name)) = (current.parent(), current.file_name()) else {
                    return Err(CreatableTargetError::Forbidden);
                };
                missing.push(name.to_owned());
                current = parent;
            }
            Err(error) => return Err(CreatableTargetError::Io(error)),
        }
    }
}

/// Read one directory, sorted by name, without following entry symlinks.
fn read_entries(dir: &Path) -> Result<Vec<FsListEntry>, FsSandboxError> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(map_io_error)? {
        let entry = entry.map_err(FsSandboxError::Io)?;
        let file_type = entry.file_type().map_err(FsSandboxError::Io)?;
        let kind = if file_type.is_dir() {
            FsListEntryKind::Directory
        } else if file_type.is_file() {
            FsListEntryKind::File
        } else {
            FsListEntryKind::Unknown
        };
        entries.push(FsListEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: path_text(&entry.path()),
            kind,
        });
    }
    entries.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(entries)
}

/// Treat a vanished path as not found; any other failure is a real I/O error.
fn map_io_error(error: std::io::Error) -> FsSandboxError {
    if error.kind() == std::io::ErrorKind::NotFound {
        FsSandboxError::NotFound
    } else {
        FsSandboxError::Io(error)
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn root_name(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path_text(root))
}

impl fmt::Display for FsSandboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FsSandboxError::Forbidden => {
                formatter.write_str("path is outside the allowed project roots")
            }
            FsSandboxError::NotFound => {
                formatter.write_str("path or allowed project root does not exist")
            }
            FsSandboxError::Io(error) => write!(formatter, "filesystem error: {error}"),
        }
    }
}

impl std::error::Error for FsSandboxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FsSandboxError::Io(error) => Some(error),
            FsSandboxError::Forbidden | FsSandboxError::NotFound => None,
        }
    }
}

impl fmt::Display for CreatableTargetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CreatableTargetError::InvalidName(message)
            | CreatableTargetError::InvalidBranch(message) => formatter.write_str(message),
            CreatableTargetError::HiddenName => {
                formatter.write_str("the project name must not start with `.`")
            }
            CreatableTargetError::Forbidden => {
                formatter.write_str("the project directory is outside the allowed project roots")
            }
            CreatableTargetError::Exists => {
                formatter.write_str("the project directory already exists")
            }
            CreatableTargetError::Io(error) => write!(formatter, "filesystem error: {error}"),
        }
    }
}

impl std::error::Error for CreatableTargetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CreatableTargetError::Io(error) => Some(error),
            _ => None,
        }
    }
}
