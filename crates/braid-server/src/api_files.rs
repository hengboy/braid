//! Confined, read-only preview of one workspace or project file.
//!
//! One authenticated request names either a workspace checkout or a registered project root and a
//! path that is either relative to it or absolute. The path is canonicalized and must still resolve
//! inside that root, so a relative `..` segment, a symbolic link that escapes, a directory, a device
//! or a path inside the host data directory is refused before any byte is read. The sole exception
//! is a regular file inside the host data directory's `session-documents` subtree, which the
//! absolute-path preview route serves so saved card documents open in a file tab. A regular file
//! above a fixed preview ceiling is refused instead of being streamed or truncated.
//!
//! A previewable response carries exactly the stored bytes: a raster image keeps its `image/*`
//! type and a valid UTF-8 file is announced as `text/plain` with an explicit charset. Active markup
//! or script, and any other byte sequence, is delivered as an opaque download so the host origin
//! can never render it. Every response forbids content sniffing, sandboxes the document and
//! forbids caching.

use std::collections::HashMap;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use braid_core::auth::AuthContext;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{FileSearchEntry, FileSearchResponse};

use crate::download;
use crate::router::{ApiError, RateLimitClass, RateLimiter};
use crate::state::ServerState;

/// Largest regular file this route will read into a preview response.
const PREVIEW_CEILING_BYTES: u64 = 2 * 1024 * 1024;

/// Query parameter naming the requested workspace file.
const PATH_PARAM: &str = "path";

/// Query parameter carrying the file-search needle.
const SEARCH_QUERY_PARAM: &str = "q";

/// Query parameter bounding one file-search page.
const SEARCH_LIMIT_PARAM: &str = "limit";

/// Row count a file search answers when the caller names no `limit`.
const DEFAULT_SEARCH_LIMIT: usize = 50;

/// Smallest file-search page size.
const MIN_SEARCH_LIMIT: usize = 1;

/// Largest file-search page size.
const MAX_SEARCH_LIMIT: usize = 200;

/// Deepest directory level a file search descends into, counting the root as level zero.
const SEARCH_MAX_DEPTH: usize = 12;

/// Largest number of directory entries one file search inspects.
const SEARCH_MAX_SCANNED: usize = 10_000;

/// Directory names a file search never descends into or reports.
const SEARCH_IGNORED_DIRS: [&str; 5] = [".git", "node_modules", "target", "dist", ".venv"];

/// Extensions whose bytes a browser could execute or render as active content.
///
/// SVG is listed here because a standalone SVG document runs script and loads external resources
/// when it is rendered as the document itself.
const ACTIVE_EXTENSIONS: [&str; 9] = [
    "html", "htm", "xhtml", "xml", "svg", "js", "mjs", "cjs", "jsx",
];

/// Which registered root bounds one preview request.
///
/// Only refusal text differs between the two boundaries; every confinement, typing, size and header
/// rule is shared.
#[derive(Clone, Copy)]
pub(crate) enum PreviewBoundary {
    Workspace,
    Project,
}

impl PreviewBoundary {
    fn label(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Project => "project",
        }
    }

    /// The recorded root could not be resolved or is no longer a directory.
    pub(crate) fn unavailable(self) -> ApiError {
        ApiError::not_found(format!("{} directory is unavailable", self.label()))
    }

    /// The requested path is the boundary root itself, which is never a previewable file.
    pub(crate) fn root_is_not_a_file(self) -> ApiError {
        forbidden(format!("the {} root is not a file", self.label()))
    }

    /// The requested path resolved outside the boundary root.
    pub(crate) fn escaped(self) -> ApiError {
        forbidden(format!("the requested path escapes the {}", self.label()))
    }

    /// Map a filesystem failure onto the canonical HTTP failures for this boundary.
    pub(crate) fn io_error(self, error: io::Error) -> ApiError {
        match error.kind() {
            io::ErrorKind::NotFound => {
                ApiError::not_found(format!("{} file not found", self.label()))
            }
            io::ErrorKind::PermissionDenied => {
                forbidden(format!("{} file access is not permitted", self.label()))
            }
            _ => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("{} file could not be read", self.label()),
            ),
        }
    }
}

/// Serve one workspace file as a safely typed preview or an opaque attachment.
pub(crate) async fn preview(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath(workspace_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    limiter.check(RateLimitClass::FilePreview, &context)?;
    let (requested, boundary, root) = workspace_root(&state, &workspace_id, &query).await?;
    preview_in_root(&state, &root, boundary, &requested).await
}

/// Serve one project file with the same confinement and typing as a workspace preview.
pub(crate) async fn preview_project(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath(project_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    limiter.check(RateLimitClass::FilePreview, &context)?;
    let (requested, boundary, root) = project_root(&state, &project_id, &query).await?;
    preview_in_root(&state, &root, boundary, &requested).await
}

/// Search one workspace checkout for regular files matching `q`.
pub(crate) async fn search(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath(workspace_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<FileSearchResponse>, ApiError> {
    limiter.check(RateLimitClass::FileSearch, &context)?;
    let boundary = PreviewBoundary::Workspace;
    let parsed = SearchQuery::parse(&query)?;
    let workspace = state
        .storage
        .get_workspace(&workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    let root = tokio::fs::canonicalize(&workspace.worktree_path)
        .await
        .map_err(|error| boundary.io_error(error))?;
    search_in_root(&state, &root, boundary, &parsed).await
}

/// Search one registered project root for regular files matching `q`.
pub(crate) async fn search_project(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath(project_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<FileSearchResponse>, ApiError> {
    limiter.check(RateLimitClass::FileSearch, &context)?;
    let boundary = PreviewBoundary::Project;
    let parsed = SearchQuery::parse(&query)?;
    let project = state
        .storage
        .get_project(&project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))?;
    let root = tokio::fs::canonicalize(&project.root_path)
        .await
        .map_err(|error| boundary.io_error(error))?;
    search_in_root(&state, &root, boundary, &parsed).await
}

/// Read the requested file path and the canonical root bounding a workspace request.
async fn workspace_root(
    state: &ServerState,
    workspace_id: &str,
    query: &HashMap<String, String>,
) -> Result<(String, PreviewBoundary, PathBuf), ApiError> {
    let requested = requested_path(query)?.to_owned();
    let boundary = PreviewBoundary::Workspace;
    let workspace = state
        .storage
        .get_workspace(workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    let root = tokio::fs::canonicalize(&workspace.worktree_path)
        .await
        .map_err(|error| boundary.io_error(error))?;
    Ok((requested, boundary, root))
}

/// Read the requested file path and the canonical root bounding a project request.
///
/// The same canonical mapping as the workspace route applies: a missing root is `404` and a
/// permission failure is `403`, so both previews answer alike.
async fn project_root(
    state: &ServerState,
    project_id: &str,
    query: &HashMap<String, String>,
) -> Result<(String, PreviewBoundary, PathBuf), ApiError> {
    let requested = requested_path(query)?.to_owned();
    let boundary = PreviewBoundary::Project;
    let project = state
        .storage
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))?;
    let root = tokio::fs::canonicalize(&project.root_path)
        .await
        .map_err(|error| boundary.io_error(error))?;
    Ok((requested, boundary, root))
}

/// Read the required `path` query parameter.
fn requested_path(query: &HashMap<String, String>) -> Result<&str, ApiError> {
    query
        .get(PATH_PARAM)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::bad_request(ErrorCode::ValidationFailed, "path is required"))
}

/// Serve one file by absolute path, outside any workspace or project boundary.
///
/// Used by session artifacts that were created outside the conversation's
/// working directory. The same regular-file ceiling, safe typing and attachment
/// disposition as confined previews apply. Regular files under the host data
/// directory's `session-documents` subtree stay readable so saved card documents
/// open in a file tab; every other path under the host data directory stays
/// unreadable.
pub(crate) async fn preview_absolute(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    limiter.check(RateLimitClass::FilePreview, &context)?;
    let requested = requested_path(&query)?;
    if requested.contains('\0') {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "path contains a NUL byte",
        ));
    }
    let requested_path = Path::new(requested);
    if !requested_path.is_absolute()
        || requested_path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(forbidden("path must be an absolute path without `..`"));
    }
    let canonical = tokio::fs::canonicalize(requested_path)
        .await
        .map_err(map_unconfined_io_error)?;
    let data_dir = tokio::fs::canonicalize(&state.data_dir)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                "host data directory is unavailable",
            )
        })?;
    if canonical.starts_with(&data_dir) {
        let session_docs_root = braid_core::storage::session_documents_root(&data_dir);
        let plan_root = data_dir.join(braid_core::storage::artifacts::AGENT_TEAM_PLAN_DIRECTORY);
        if !canonical.starts_with(&session_docs_root) && !canonical.starts_with(&plan_root) {
            return Err(forbidden(
                "the requested path is inside the host data directory",
            ));
        }
    }
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(map_unconfined_io_error)?;
    if !metadata.is_file() {
        return Err(forbidden("only a regular file can be previewed"));
    }
    if metadata.len() > PREVIEW_CEILING_BYTES {
        return Err(preview_too_large());
    }
    let bytes = tokio::fs::read(&canonical)
        .await
        .map_err(map_unconfined_io_error)?;
    if bytes.len() as u64 > PREVIEW_CEILING_BYTES {
        return Err(preview_too_large());
    }
    Ok(preview_response(&canonical, bytes))
}

/// Map a filesystem failure on an absolute-path preview onto the canonical HTTP failures.
fn map_unconfined_io_error(error: io::Error) -> ApiError {
    match error.kind() {
        io::ErrorKind::NotFound => ApiError::not_found("file not found"),
        io::ErrorKind::PermissionDenied => forbidden("file access is not permitted"),
        _ => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "file could not be read",
        ),
    }
}

/// Serve one file confined to `root`, an already canonical directory that bounds the request.
async fn preview_in_root(
    state: &ServerState,
    root: &Path,
    boundary: PreviewBoundary,
    requested: &str,
) -> Result<Response, ApiError> {
    let canonical = confine_target(root, Some(&state.data_dir), boundary, requested).await?;

    // The boundary root itself is a directory, not a previewable file.
    if canonical == root {
        return Err(boundary.root_is_not_a_file());
    }

    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|error| boundary.io_error(error))?;
    if !metadata.is_file() {
        return Err(forbidden("only a regular file can be previewed"));
    }
    if metadata.len() > PREVIEW_CEILING_BYTES {
        return Err(preview_too_large());
    }
    let bytes = tokio::fs::read(&canonical)
        .await
        .map_err(|error| boundary.io_error(error))?;
    // The length check above and the read are separate operations, so a file that grew in between
    // must not slip past the ceiling.
    if bytes.len() as u64 > PREVIEW_CEILING_BYTES {
        return Err(preview_too_large());
    }

    Ok(preview_response(&canonical, bytes))
}

/// A parsed file-search request.
struct SearchQuery {
    /// Lowercased needle matched case-insensitively; empty skips the traversal entirely.
    needle: String,
    /// Clamped page size.
    limit: usize,
}

impl SearchQuery {
    /// Read `q` and `limit`, clamping the page size into `1..=200`.
    fn parse(query: &HashMap<String, String>) -> Result<Self, ApiError> {
        let limit = match query.get(SEARCH_LIMIT_PARAM) {
            None => DEFAULT_SEARCH_LIMIT,
            Some(raw) => raw
                .trim()
                .parse::<usize>()
                .map_err(|_| {
                    ApiError::bad_request(ErrorCode::ValidationFailed, "limit must be an integer")
                })?
                .clamp(MIN_SEARCH_LIMIT, MAX_SEARCH_LIMIT),
        };
        Ok(Self {
            needle: query
                .get(SEARCH_QUERY_PARAM)
                .map(|value| value.trim().to_lowercase())
                .unwrap_or_default(),
            limit,
        })
    }
}

/// One file matched by a search, with the score that ranks filename matches first.
struct SearchHit {
    entry: FileSearchEntry,
    filename_match: bool,
}

/// Search `root` for regular files whose relative path contains `needle`.
///
/// The traversal never follows a symlink and never enters an ignored directory; filename matches
/// rank before path-only matches, ties break lexicographically by path, and the page stops at
/// `limit`. `truncated` reports a depth, scanned-entry or result bound that stopped the walk early.
async fn search_in_root(
    state: &ServerState,
    root: &Path,
    boundary: PreviewBoundary,
    query: &SearchQuery,
) -> Result<Json<FileSearchResponse>, ApiError> {
    if query.needle.is_empty() {
        return Ok(Json(FileSearchResponse {
            entries: Vec::new(),
            truncated: false,
        }));
    }
    let root_is_directory = tokio::fs::metadata(root)
        .await
        .is_ok_and(|metadata| metadata.is_dir());
    if !root_is_directory {
        return Err(boundary.unavailable());
    }
    let data_dir = tokio::fs::canonicalize(&state.data_dir)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                "host data directory is unavailable",
            )
        })?;
    // The recorded root is the boundary, so a managed worktree under `data_dir` stays
    // searchable, and a root outside `data_dir` keeps that exclusion. That exclusion is defensive
    // depth only: the walk never follows a symlink and only enumerates entries below the already
    // canonical root, so it cannot currently match, while a future path source stays confined.
    let excluded = if root.starts_with(&data_dir) {
        None
    } else {
        Some(data_dir)
    };

    let root_owned = root.to_path_buf();
    let needle = query.needle.clone();
    let limit = query.limit;
    let hits = tokio::task::spawn_blocking(move || {
        walk_matching_files(&root_owned, excluded.as_deref(), &needle, limit)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "file search did not complete",
        )
    })?;
    Ok(Json(hits))
}

/// Breadth-first walk that collects matching regular files under `root`.
///
/// Directories are queued with their depth; a level deeper than [`SEARCH_MAX_DEPTH`], an entry past
/// [`SEARCH_MAX_SCANNED`] inspected entries, or a `limit` that already filled the page marks the
/// answer truncated. An entry symlink is classified from its own type, so it is neither a directory
/// to enter nor a regular file to report.
fn walk_matching_files(
    root: &Path,
    excluded: Option<&Path>,
    needle: &str,
    limit: usize,
) -> FileSearchResponse {
    let excluded_from = |path: &Path| excluded.is_some_and(|dir| path.starts_with(dir));

    let mut hits: Vec<SearchHit> = Vec::new();
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut scanned = 0usize;
    let mut truncated = false;

    'walk: while let Some((dir, depth)) = queue.pop_front() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if scanned >= SEARCH_MAX_SCANNED {
                truncated = true;
                break 'walk;
            }
            scanned += 1;
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            // An entry symlink is classified from its own type, so it is neither entered as a
            // directory nor reported as a regular file, whatever it points at.
            if file_type.is_symlink() {
                continue;
            }
            let entry_path = entry.path();
            if excluded_from(&entry_path) {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if file_type.is_dir() {
                if SEARCH_IGNORED_DIRS.contains(&file_name.as_str()) {
                    continue;
                }
                if depth + 1 > SEARCH_MAX_DEPTH {
                    truncated = true;
                    continue;
                }
                queue.push_back((entry_path, depth + 1));
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let relative = entry_path
                .strip_prefix(root)
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| file_name.clone());
            if !relative.to_lowercase().contains(needle) {
                continue;
            }
            let filename_match = file_name.to_lowercase().contains(needle);
            hits.push(SearchHit {
                entry: FileSearchEntry {
                    path: relative,
                    name: file_name,
                },
                filename_match,
            });
        }
    }

    if hits.len() > limit {
        truncated = true;
    }
    hits.sort_by(|left, right| {
        right
            .filename_match
            .cmp(&left.filename_match)
            .then_with(|| left.entry.path.cmp(&right.entry.path))
    });
    let entries = hits.into_iter().take(limit).map(|hit| hit.entry).collect();
    FileSearchResponse { entries, truncated }
}

/// Resolve `requested` to a canonical path confined to the already canonical `root`.
///
/// The root must still be a directory, a relative request is resolved under it, and the
/// canonical target must stay inside the root and outside the host data directory when the root
/// is not itself a managed workspace under that directory. Shared by the `/file` routes and the
/// loopback preview server so both enforce the same confinement.
pub(crate) async fn confine_target(
    root: &Path,
    data_dir: Option<&Path>,
    boundary: PreviewBoundary,
    requested: &str,
) -> Result<PathBuf, ApiError> {
    let root_is_directory = tokio::fs::metadata(root)
        .await
        .is_ok_and(|metadata| metadata.is_dir());
    if !root_is_directory {
        return Err(boundary.unavailable());
    }
    let target = resolve_target(root, requested)?;
    let canonical = tokio::fs::canonicalize(&target)
        .await
        .map_err(|error| boundary.io_error(error))?;
    ensure_confined(root, data_dir, boundary, &canonical).await?;
    Ok(canonical)
}

/// Require one already canonical path to stay inside `root` and outside the host data directory.
pub(crate) async fn ensure_confined(
    root: &Path,
    data_dir: Option<&Path>,
    boundary: PreviewBoundary,
    canonical: &Path,
) -> Result<(), ApiError> {
    if !canonical.starts_with(root) {
        return Err(boundary.escaped());
    }
    if let Some(data_dir) = data_dir {
        let data_dir = tokio::fs::canonicalize(data_dir).await.map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                "host data directory is unavailable",
            )
        })?;
        // A managed worktree checkout may itself live under the host data directory. When the
        // recorded root is inside `data_dir`, the containment check above is the boundary and the
        // file is a legitimate workspace file. Any path that is not inside the registered root
        // was already refused above, so a non-root file under `data_dir` still never leaves this
        // route.
        if !root.starts_with(&data_dir) && canonical.starts_with(&data_dir) {
            return Err(forbidden(
                "the requested path is inside the host data directory",
            ));
        }
    }
    Ok(())
}

/// Turn one requested path into the filesystem path to canonicalize.
///
/// A relative request is joined to the canonical boundary root, while an absolute request is used
/// as written so the containment check can decide it. A NUL byte or a `..` component is refused
/// before the filesystem sees it.
fn resolve_target(root: &Path, requested: &str) -> Result<PathBuf, ApiError> {
    if requested.contains('\0') {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "path contains a NUL byte",
        ));
    }
    let path = Path::new(requested);
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(forbidden("path traversal is not allowed"));
    }
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(root.join(path))
    }
}

/// Build a response whose type and disposition describe `bytes` safely.
fn preview_response(path: &Path, bytes: Vec<u8>) -> Response {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    let extension = extension.as_deref();
    let active = extension.is_some_and(|value| ACTIVE_EXTENSIONS.contains(&value));

    let (content_type, disposition) = if active {
        ("application/octet-stream", true)
    } else if let Some(image_type) = extension.and_then(image_content_type) {
        (image_type, false)
    } else if std::str::from_utf8(&bytes).is_ok() {
        ("text/plain; charset=utf-8", false)
    } else {
        ("application/octet-stream", true)
    };

    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    download::harden(headers);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if disposition {
        let filename = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        headers.insert(
            header::CONTENT_DISPOSITION,
            download::attachment_disposition(filename),
        );
    }
    response
}

/// The MIME type of a raster image a browser may render without executing a document.
fn image_content_type(extension: &str) -> Option<&'static str> {
    match extension {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "avif" => Some("image/avif"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

/// The explicit refusal for a file above the preview ceiling.
fn preview_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::PayloadTooLarge,
        format!("preview is limited to {PREVIEW_CEILING_BYTES} bytes"),
    )
}

/// The canonical refusal for a path outside the permitted preview boundary.
fn forbidden(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
}
