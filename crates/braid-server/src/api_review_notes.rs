//! Read-only listing of host-persisted diff review notes for one workspace.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use braid_protocol::http::ReviewNotesResponse;

use crate::router::ApiError;
use crate::state::ServerState;

pub(crate) async fn list_review_notes(
    State(state): State<Arc<ServerState>>,
    UrlPath(workspace_id): UrlPath<String>,
) -> Result<Json<ReviewNotesResponse>, ApiError> {
    if state.storage.get_workspace(&workspace_id).await?.is_none() {
        return Err(ApiError::not_found("workspace not found"));
    }
    let notes = state.storage.list_review_notes(&workspace_id).await?;
    Ok(Json(ReviewNotesResponse { notes }))
}
