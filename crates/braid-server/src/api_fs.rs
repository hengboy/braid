//! Sandboxed read-only directory browsing for the remote directory picker.
//!
//! The listing is confined to the roots this host configured, and every request re-canonicalizes
//! them, so a root that disappeared while the host ran produces `not_found` instead of a stale
//! view. A path outside a root, or one carrying `..`, is `forbidden`; a plain filesystem failure is
//! reported as an internal error rather than a caller mistake.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use braid_core::fs_sandbox::{FsSandbox, FsSandboxError};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::FsListResponse;

use crate::router::ApiError;
use crate::state::ServerState;

/// Query parameter naming the absolute directory to list.
const PATH_PARAM: &str = "path";

/// List one directory inside the configured project roots.
pub(crate) async fn list(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<FsListResponse>, ApiError> {
    let sandbox = FsSandbox::new(state.allowed_project_roots.clone());
    let requested = query.get(PATH_PARAM).map(String::as_str);
    let listing = sandbox.list(requested).map_err(sandbox_error)?;
    Ok(Json(listing))
}

/// Map a sandbox refusal onto the canonical HTTP failures.
fn sandbox_error(error: FsSandboxError) -> ApiError {
    match error {
        FsSandboxError::Forbidden => ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            error.to_string(),
        ),
        FsSandboxError::NotFound => ApiError::not_found(error.to_string()),
        FsSandboxError::Io(_) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            error.to_string(),
        ),
    }
}
