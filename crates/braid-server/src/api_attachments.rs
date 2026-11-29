//! Attachment upload, listing and download endpoints.
//!
//! An upload is the only endpoint that accepts a body larger than the global request cap. It is
//! mounted with its own route-level limit derived from the advertised attachment ceiling and it
//! enforces that ceiling on the file field itself while streaming, so a declared content length is
//! never trusted. Attachment bytes are content-addressed: identical files share one blob and each
//! upload still records its own metadata row.
//!
//! A historical attachment stays downloadable after its thread's workspace is cleaned, because the
//! bytes live in the host blob store rather than in the removed worktree. Serving always forbids
//! content sniffing and marks active content as a download.

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::multipart::{Field, Multipart, MultipartError};
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use braid_core::storage::attachment_to_wire;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{AttachmentInfo, AttachmentsResponse};
use uuid::Uuid;

use crate::router::ApiError;
use crate::state::ServerState;

/// Largest value accepted for a non-file multipart field such as `thread_id`.
const MAX_TEXT_FIELD_BYTES: usize = 1024 * 1024;

/// Content types a browser may execute or render as active content.
///
/// Matched against the bare type with parameters removed and case folded, so a declared
/// `IMAGE/SVG+XML; charset=utf-8` is still treated as active.
const ACTIVE_CONTENT_TYPES: [&str; 7] = [
    "text/html",
    "application/xhtml+xml",
    "image/svg+xml",
    "text/xml",
    "application/xml",
    "text/javascript",
    "application/javascript",
];

/// Store one uploaded file against a thread.
///
/// `thread_id` must name a stored thread whose workspace is still active. The file field must carry
/// between one byte and the host's advertised attachment ceiling.
pub(crate) async fn upload(
    State(state): State<Arc<ServerState>>,
    mut multipart: Multipart,
) -> Result<Json<AttachmentInfo>, ApiError> {
    let file_limit = usize::try_from(state.max_attachment_bytes).unwrap_or(usize::MAX);
    let mut thread_id: Option<String> = None;
    let mut file: Option<UploadedFile> = None;

    while let Some(field) = multipart.next_field().await.map_err(multipart_error)? {
        let name = field.name().map(str::to_owned).unwrap_or_default();
        let filename = field.file_name().map(str::to_owned);
        if name == "file" && filename.is_some() {
            let mime_type = field
                .content_type()
                .map(str::to_owned)
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            let filename = sanitize_filename(filename.as_deref().unwrap_or_default());
            let bytes = read_field(field, file_limit, "file").await?;
            file = Some(UploadedFile {
                filename,
                mime_type,
                bytes,
            });
        } else {
            let bytes = read_field(field, MAX_TEXT_FIELD_BYTES, "form field").await?;
            if name == "thread_id" {
                thread_id = Some(String::from_utf8_lossy(&bytes).trim().to_owned());
            }
        }
    }

    let Some(thread_id) = thread_id.filter(|value| !value.is_empty()) else {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "thread_id is required",
        ));
    };
    let Some(file) = file else {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "file is required",
        ));
    };
    if file.bytes.is_empty() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "the uploaded file is empty",
        ));
    }

    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    let workspace = state
        .storage
        .get_workspace(&thread.workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    if workspace.status != braid_protocol::domain::WorkspaceStatus::Active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "attachments require an active workspace",
        ));
    }

    let sha256 = state.blobs.put(&file.bytes).await?;
    let attachment_id = Uuid::now_v7().to_string();
    let created_at = braid_core::now_ms();
    state
        .storage
        .insert_attachment(
            &attachment_id,
            Some(&thread.thread_id),
            &sha256,
            &file.filename,
            &file.mime_type,
            i64::try_from(file.bytes.len()).unwrap_or(i64::MAX),
            created_at,
        )
        .await?;

    Ok(Json(AttachmentInfo {
        attachment_id,
        thread_id: thread.thread_id,
        name: file.filename,
        mime_type: file.mime_type,
        size_bytes: file.bytes.len() as u64,
        sha256,
        created_at,
    }))
}

/// List the attachments attributed to one thread.
pub(crate) async fn list(
    State(state): State<Arc<ServerState>>,
    Path(thread_id): Path<String>,
) -> Result<Json<AttachmentsResponse>, ApiError> {
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    let attachments = state
        .storage
        .list_attachments(&thread.thread_id)
        .await?
        .iter()
        .map(|record| attachment_to_wire(record, &thread.thread_id))
        .collect();
    Ok(Json(AttachmentsResponse { attachments }))
}

/// Serve one attachment's bytes with a fixed download-oriented response.
///
/// Every response is a download: the disposition always carries an ASCII fallback plus an RFC 5987
/// UTF-8 name, active content is downgraded to a binary stream, and the nosniff and sandbox
/// headers stop the host origin from ever rendering the bytes.
pub(crate) async fn download(
    State(state): State<Arc<ServerState>>,
    Path(attachment_id): Path<String>,
) -> Result<Response, ApiError> {
    let record = state
        .storage
        .get_attachment(&attachment_id)
        .await?
        .ok_or_else(|| ApiError::not_found("attachment not found"))?;
    let bytes = state.blobs.get(&record.sha256).await?;
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        download_content_type(&record.mime_type),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        attachment_disposition(&record.filename),
    );
    Ok(response)
}

/// Map a stored MIME type to a download-safe `Content-Type`.
///
/// Active content never keeps its declared type, because rendering it in the host origin would run
/// the uploaded markup or script; safe types keep the type recorded at upload time.
fn download_content_type(mime_type: &str) -> HeaderValue {
    let base = mime_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if mime_type.trim().is_empty() || ACTIVE_CONTENT_TYPES.contains(&base.as_str()) {
        return HeaderValue::from_static("application/octet-stream");
    }
    HeaderValue::from_str(mime_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"))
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
///
/// Every non-ASCII or unsafe character becomes `_`, so a Chinese name still yields a usable
/// fallback for clients that ignore the RFC 5987 parameter.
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
///
/// Only the RFC 5987 `attr-char` set stays literal; every other UTF-8 byte is escaped.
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

/// One parsed file field held until its thread has been verified.
struct UploadedFile {
    filename: String,
    mime_type: String,
    bytes: Vec<u8>,
}

/// Read one multipart field while enforcing a byte ceiling on the decoded value.
async fn read_field(mut field: Field<'_>, limit: usize, label: &str) -> Result<Vec<u8>, ApiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(payload_too_large(format!("{label} exceeds {limit} bytes")));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Translate a streaming multipart failure into the canonical error body.
fn multipart_error(error: MultipartError) -> ApiError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE || is_body_limit_error(&error) {
        return payload_too_large(error.body_text());
    }
    ApiError::bad_request(ErrorCode::ValidationFailed, error.body_text())
}

/// Whether the failure came from the limited-body wrapper.
///
/// The wrapper's length error can reach the multipart decoder without axum's own downcast seeing
/// it, so the stable message of the standard `LengthLimitError` identifies the same condition.
fn is_body_limit_error(error: &dyn std::error::Error) -> bool {
    let mut source = Some(error);
    while let Some(current) = source {
        if current.to_string().contains("length limit exceeded") {
            return true;
        }
        source = current.source();
    }
    false
}

/// The structured failure for a body or field past its configured ceiling.
fn payload_too_large(message: impl Into<String>) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::PayloadTooLarge,
        message,
    )
}

/// Reduce a client-supplied file name to a single safe path segment.
fn sanitize_filename(raw: &str) -> String {
    let segment = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches('.');
    let cleaned: String = segment
        .chars()
        .filter(|character| !character.is_control())
        .take(200)
        .collect();
    if cleaned.is_empty() {
        "attachment".to_owned()
    } else {
        cleaned
    }
}
