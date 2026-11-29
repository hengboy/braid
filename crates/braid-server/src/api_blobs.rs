//! Binary blob retrieval guarded by strict digest validation.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use braid_core::error::CoreError;
use braid_protocol::error::ErrorCode;

use crate::router::ApiError;
use crate::state::ServerState;

/// Return the bytes of one blob, or `400` when the digest is not a lowercase SHA-256 hex digest.
///
/// A blob is always served as an opaque download: the type is never inferred from the stored bytes,
/// and the nosniff, attachment and sandbox headers keep the host origin from rendering it.
pub(crate) async fn get_blob(
    State(state): State<Arc<ServerState>>,
    axum::extract::Path(sha256): axum::extract::Path<String>,
) -> Response {
    match state.blobs.get(&sha256).await {
        Ok(bytes) => {
            let mut response = Response::new(Body::from(bytes));
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment"),
            );
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            headers.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("sandbox"),
            );
            response
        }
        Err(CoreError::InvalidHash) => {
            ApiError::bad_request(ErrorCode::BlobInvalidHash, "invalid blob hash").into_response()
        }
        Err(CoreError::NotFound) => ApiError::not_found("blob not found").into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}
