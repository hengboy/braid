//! Read-only directory browsing for the remote directory picker.
//!
//! Any existing absolute directory may be listed: the host browses its own filesystem with no
//! allowlist. A relative path or one carrying `..` is refused as `forbidden`, and a plain
//! filesystem failure is reported as an internal error rather than a caller mistake. An omitted
//! path lists the user's home directory when one can be resolved, and the response's `roots` names
//! that home directory for compatibility with older clients.

use std::collections::HashMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use braid_core::auth::AuthContext;
use braid_core::storage::default_home_directory;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{FsListEntry, FsListEntryKind, FsListResponse};

use crate::router::{ApiError, RateLimitClass, RateLimiter};
use crate::state::ServerState;

/// Query parameter naming the absolute directory to list.
const PATH_PARAM: &str = "path";

/// Largest number of entries one directory listing returns; a huge directory is cut off instead
/// of turning one request into an unbounded response.
const MAX_FS_LIST_ENTRIES: usize = 1000;

/// Why a directory listing was refused or could not be produced.
#[derive(Debug)]
enum FsListError {
    /// The requested path is relative or contains `..`.
    Forbidden,
    /// The requested path does not name an existing directory, or no home directory resolved.
    NotFound,
    /// The filesystem call failed for another reason.
    Io(io::Error),
}

impl FsListError {
    fn into_api_error(self) -> ApiError {
        match self {
            Self::Forbidden => ApiError::new(
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                "path must be an absolute path without `..`",
            ),
            Self::NotFound => ApiError::not_found("path does not exist or is not a directory"),
            Self::Io(error) => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("filesystem error: {error}"),
            ),
        }
    }
}

/// List one existing directory, or the user's home directory when `path` is absent or empty.
pub(crate) async fn list(
    State(_state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<FsListResponse>, ApiError> {
    limiter.check(RateLimitClass::FsList, &context)?;
    let requested = query.get(PATH_PARAM).cloned();
    let mut listing = tokio::task::spawn_blocking(move || list_directory(requested.as_deref()))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                "directory listing did not complete",
            )
        })?
        .map_err(FsListError::into_api_error)?;
    if listing.entries.len() > MAX_FS_LIST_ENTRIES {
        listing.entries.truncate(MAX_FS_LIST_ENTRIES);
    }
    Ok(Json(listing))
}

/// Resolve and list the requested directory.
fn list_directory(path: Option<&str>) -> Result<FsListResponse, FsListError> {
    let home = resolved_home();
    let roots: Vec<String> = home.iter().map(|dir| path_text(dir)).collect();
    let directory = match path {
        None | Some("") => home.ok_or(FsListError::NotFound)?,
        Some(requested) => resolve_directory(requested)?,
    };
    let parent_path = directory.parent().map(path_text);
    Ok(FsListResponse {
        current_path: path_text(&directory),
        parent_path,
        roots,
        entries: read_entries(&directory)?,
    })
}

/// Resolve the user's home directory to its canonical directory when it exists.
fn resolved_home() -> Option<PathBuf> {
    let home = default_home_directory()?;
    let canonical = std::fs::canonicalize(home).ok()?;
    canonical.is_dir().then_some(canonical)
}

/// Resolve one requested path after rejecting relative paths and `..`, then canonicalize it.
fn resolve_directory(requested: &str) -> Result<PathBuf, FsListError> {
    let requested = Path::new(requested);
    if !requested.is_absolute()
        || requested
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(FsListError::Forbidden);
    }
    let canonical = std::fs::canonicalize(requested).map_err(map_io_error)?;
    if !canonical.is_dir() {
        return Err(FsListError::NotFound);
    }
    Ok(canonical)
}

/// Read one directory, sorted by name, without following entry symlinks.
fn read_entries(dir: &Path) -> Result<Vec<FsListEntry>, FsListError> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(map_io_error)? {
        let entry = entry.map_err(FsListError::Io)?;
        let file_type = entry.file_type().map_err(FsListError::Io)?;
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
fn map_io_error(error: io::Error) -> FsListError {
    if error.kind() == io::ErrorKind::NotFound {
        FsListError::NotFound
    } else {
        FsListError::Io(error)
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
