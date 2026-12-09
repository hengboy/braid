//! Read-only listing of the skills and commands one agent loads for a project.
//!
//! The route names a registered project and a provider; discovery itself lives in
//! `braid_adapters::extensions` because the directory map and invocation syntax are provider
//! knowledge. User-scoped directories are read from the host's home directory, so a remote client
//! sees the files the agent will actually load on this machine.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use braid_adapters::extensions::list_agent_extensions;
use braid_core::storage::default_home_directory;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::AgentExtensionList;

use crate::router::ApiError;
use crate::state::ServerState;

/// Query parameter naming the agent whose extensions are listed.
const PROVIDER_PARAM: &str = "provider";

/// Serve the skills and commands available to one provider in one project.
pub(crate) async fn list(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<AgentExtensionList>, ApiError> {
    let provider = query
        .get(PROVIDER_PARAM)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::bad_request(ErrorCode::ValidationFailed, "provider is required"))?
        .to_owned();
    let project = state
        .storage
        .get_project(&project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))?;
    let root = PathBuf::from(project.root_path);
    let home = default_home_directory();
    let list = tokio::task::spawn_blocking(move || {
        list_agent_extensions(&provider, Some(&root), home.as_deref())
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "agent extension listing failed",
        )
    })?;
    Ok(Json(list))
}
