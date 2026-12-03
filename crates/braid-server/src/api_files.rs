//! Confined, read-only preview of one workspace file.
//!
//! One authenticated request names a workspace and a path that is either relative to its recorded
//! checkout or absolute. The path is canonicalized and must still resolve inside that checkout, so
//! a relative `..` segment, a symbolic link that escapes, a directory, a device or a path inside the
//! host data directory is refused before any byte is read. A regular file above a fixed preview
//! ceiling is refused instead of being streamed or truncated.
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

/// Serve one workspace file as a safely typed preview or an opaque attachment.
pub(crate) async fn preview(
    State(state): State<Arc<ServerState>>,
    UrlPath(workspace_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, ApiError> {
    let requested = query
        .get(PATH_PARAM)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| ApiError::bad_request(ErrorCode::ValidationFailed, "path is required"))?;

    let workspace = state
        .storage
        .get_workspace(&workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;

    let root = tokio::fs::canonicalize(&workspace.worktree_path)
        .await
        .map_err(file_io_error)?;
    let root_is_directory = tokio::fs::metadata(&root)
        .await
        .is_ok_and(|metadata| metadata.is_dir());
    if !root_is_directory {
        return Err(ApiError::not_found("workspace directory is unavailable"));
    }

    let target = resolve_target(&root, requested)?;
    let canonical = tokio::fs::canonicalize(&target)
        .await
        .map_err(file_io_error)?;

    // The checkout itself is a boundary, not a previewable file.
    if canonical == root {
        return Err(forbidden("the workspace root is not a file"));
    }
    if !canonical.starts_with(&root) {
        return Err(forbidden("the requested path escapes the workspace"));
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
    // recorded checkout root is inside `data_dir`, the workspace containment check above is the
    // boundary and the file is a legitimate workspace file. Any path that is not inside the
    // registered checkout was already refused above, so a non-workspace file under `data_dir` still
    // never leaves this route.
    if !root.starts_with(&data_dir) && canonical.starts_with(&data_dir) {
        return Err(forbidden(
            "the requested path is inside the host data directory",
        ));
    }

    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(file_io_error)?;
    if !metadata.is_file() {
        return Err(forbidden("only a regular file can be previewed"));
    }
    if metadata.len() > PREVIEW_CEILING_BYTES {
        return Err(preview_too_large());
    }
    let bytes = tokio::fs::read(&canonical).await.map_err(file_io_error)?;
    // The length check above and the read are separate operations, so a file that grew in between
    // must not slip past the ceiling.
    if bytes.len() as u64 > PREVIEW_CEILING_BYTES {
        return Err(preview_too_large());
    }

    Ok(preview_response(&canonical, bytes))
}

/// Turn one requested path into the filesystem path to canonicalize.
///
/// A relative request is joined to the canonical workspace root, while an absolute request is used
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

/// Map a filesystem failure onto the canonical HTTP failures.
fn file_io_error(error: io::Error) -> ApiError {
    match error.kind() {
        io::ErrorKind::NotFound => ApiError::not_found("workspace file not found"),
        io::ErrorKind::PermissionDenied => forbidden("workspace file access is not permitted"),
        _ => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "workspace file could not be read",
        ),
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
