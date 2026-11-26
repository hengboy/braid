//! Binary blob retrieval guarded by strict digest validation.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use braid_core::error::CoreError;
use braid_protocol::error::ErrorCode;

use crate::router::ApiError;
use crate::state::ServerState;

/// Return the bytes of one blob, or `400` when the digest is not a lowercase SHA-256 hex digest.
pub(crate) async fn get_blob(
    State(state): State<Arc<ServerState>>,
    axum::extract::Path(sha256): axum::extract::Path<String>,
) -> Response {
    match state.blobs.get(&sha256).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            )],
            Bytes::from(bytes),
        )
            .into_response(),
        Err(CoreError::InvalidHash) => {
            ApiError::bad_request(ErrorCode::BlobInvalidHash, "invalid blob hash").into_response()
        }
        Err(CoreError::NotFound) => ApiError::not_found("blob not found").into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}
