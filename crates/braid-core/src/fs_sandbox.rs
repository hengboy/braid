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

/// Directory listings confined to a set of allowed roots.
pub struct FsSandbox {
    roots: Vec<PathBuf>,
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

impl FsSandbox {
    /// Build a sandbox over `roots`, as configured. Roots are resolved again per request.
    pub fn new(roots: Vec<PathBuf>) -> FsSandbox {
        FsSandbox { roots }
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
