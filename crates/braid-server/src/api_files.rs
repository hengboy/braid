//! Confined, read-only preview of one workspace or project file.
//!
//! One authenticated request names either a workspace checkout or a registered project root and a
//! path that is either relative to it or absolute. The path is canonicalized and must still resolve
//! inside that root, so a relative `..` segment, a symbolic link that escapes, a directory, a device
//! or a path inside the host data directory is refused before any byte is read. A regular file above
//! a fixed preview ceiling is refused instead of being streamed or truncated.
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

use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use braid_protocol::error::ErrorCode;

use crate::router::ApiError;
use crate::state::ServerState;

/// Largest regular file this route will read into a preview response.
const PREVIEW_CEILING_BYTES: u64 = 2 * 1024 * 1024;

/// Query parameter naming the requested workspace file.
const PATH_PARAM: &str = "path";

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
enum PreviewBoundary {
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
    fn unavailable(self) -> ApiError {
        ApiError::not_found(format!("{} directory is unavailable", self.label()))
    }

    /// The requested path is the boundary root itself, which is never a previewable file.
    fn root_is_not_a_file(self) -> ApiError {
        forbidden(format!("the {} root is not a file", self.label()))
    }

    /// The requested path resolved outside the boundary root.
    fn escaped(self) -> ApiError {
        forbidden(format!("the requested path escapes the {}", self.label()))
    }

    /// Map a filesystem failure onto the canonical HTTP failures for this boundary.
    fn io_error(self, error: io::Error) -> ApiError {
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
    UrlPath(workspace_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let requested = requested_path(&query)?;
    let boundary = PreviewBoundary::Workspace;

    let workspace = state
        .storage
        .get_workspace(&workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;

    let root = tokio::fs::canonicalize(&workspace.worktree_path)
        .await
        .map_err(|error| boundary.io_error(error))?;
    preview_in_root(&state, &root, boundary, requested).await
}

/// Serve one project file with the same confinement and typing as a workspace preview.
pub(crate) async fn preview_project(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let requested = requested_path(&query)?;
    let boundary = PreviewBoundary::Project;

    let project = state
        .storage
        .get_project(&project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))?;

    // The same canonical mapping as the workspace route: a missing root is
    // `404` and a permission failure is `403`, so both previews answer alike.
    let root = tokio::fs::canonicalize(&project.root_path)
        .await
        .map_err(|error| boundary.io_error(error))?;
    preview_in_root(&state, &root, boundary, requested).await
}

/// Read the required `path` query parameter.
fn requested_path(query: &HashMap<String, String>) -> Result<&str, ApiError> {
    query
        .get(PATH_PARAM)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::bad_request(ErrorCode::ValidationFailed, "path is required"))
}

/// Serve one file confined to `root`, an already canonical directory that bounds the request.
async fn preview_in_root(
    state: &ServerState,
    root: &Path,
    boundary: PreviewBoundary,
    requested: &str,
) -> Result<Response, ApiError> {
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

    // The boundary root itself is a directory, not a previewable file.
    if canonical == root {
        return Err(boundary.root_is_not_a_file());
    }
    if !canonical.starts_with(root) {
        return Err(boundary.escaped());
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
    // A managed isolated worktree checkout may itself live under the host data directory. When the
    // recorded root is inside `data_dir`, the containment check above is the boundary and the file
    // is a legitimate workspace file. Any path that is not inside the registered root was already
    // refused above, so a non-root file under `data_dir` still never leaves this route.
    if !root.starts_with(&data_dir) && canonical.starts_with(&data_dir) {
        return Err(forbidden(
            "the requested path is inside the host data directory",
        ));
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
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if disposition {
        let filename = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        headers.insert(
            header::CONTENT_DISPOSITION,
            attachment_disposition(filename),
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

/// Build the download disposition with an ASCII fallback and an RFC 5987 UTF-8 file name.
fn attachment_disposition(filename: &str) -> HeaderValue {
    let filename = if filename.is_empty() {
        "attachment"
    } else {
        filename
    };
    let value = format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_fallback_filename(filename),
        rfc5987_encode(filename)
    );
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// Reduce a file name to the ASCII characters a quoted header parameter can carry.
fn ascii_fallback_filename(filename: &str) -> String {
    let fallback: String = filename
        .chars()
        .map(|character| {
            if character.is_ascii()
                && !character.is_ascii_control()
                && character != '"'
                && character != '\\'
            {
                character
            } else {
                '_'
            }
        })
        .collect();
    if fallback.is_empty() {
        "attachment".to_owned()
    } else {
        fallback
    }
}

/// Percent-encode a file name for the RFC 5987 `filename*` parameter.
fn rfc5987_encode(filename: &str) -> String {
    let mut encoded = String::with_capacity(filename.len());
    for byte in filename.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            )
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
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
