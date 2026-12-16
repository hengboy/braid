//! Sandboxed read-only directory browsing for the remote directory picker.
//!
//! The listing is confined to the roots this host configured, and every request re-canonicalizes
//! them, so a root that disappeared while the host ran produces `not_found` instead of a stale
//! view. A path outside a root, or one carrying `..`, is `forbidden`; a plain filesystem failure is
//! reported as an internal error rather than a caller mistake.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use braid_core::auth::AuthContext;
use braid_core::fs_sandbox::FsSandbox;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::FsListResponse;

use crate::router::{ApiError, RateLimitClass, RateLimiter};
use crate::state::ServerState;

/// Query parameter naming the absolute directory to list.
const PATH_PARAM: &str = "path";

/// Largest number of entries one directory listing returns; a huge directory is cut off instead
/// of turning one request into an unbounded response.
const MAX_FS_LIST_ENTRIES: usize = 1000;

/// List one directory inside the configured project roots.
pub(crate) async fn list(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<FsListResponse>, ApiError> {
    limiter.check(RateLimitClass::FsList, &context)?;
    let roots = state.allowed_project_roots.clone();
    let requested = query.get(PATH_PARAM).cloned();
    let mut listing = tokio::task::spawn_blocking(move || {
        let sandbox = FsSandbox::new(roots);
        sandbox.list(requested.as_deref())
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "directory listing did not complete",
        )
    })??;
    if listing.entries.len() > MAX_FS_LIST_ENTRIES {
        listing.entries.truncate(MAX_FS_LIST_ENTRIES);
    }
    Ok(Json(listing))
}
