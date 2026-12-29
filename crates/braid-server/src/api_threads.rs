//! Bounded thread search across every project of the host.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    AgentTeamWorkersResponse, RunningBackgroundTasksResponse, ThreadSearchResponse,
};

use crate::router::ApiError;
use crate::state::ServerState;

/// Row count answered when the caller names no `limit`.
const DEFAULT_SEARCH_LIMIT: i64 = 50;
/// Smallest row count a search will return.
const MIN_SEARCH_LIMIT: i64 = 1;
/// Largest row count a search will return.
const MAX_SEARCH_LIMIT: i64 = 50;

/// Search titles, user messages and assistant messages on the active host.
///
/// The query is trimmed by storage, so a whitespace-only term answers an empty result set. An
/// absent `project_ids` searches every project, including the hidden No Project space; a supplied
/// comma-separated list narrows the search to those projects. A non-numeric `limit` is a validation
/// failure rather than an implicit default.
pub(crate) async fn search(
    State(state): State<Arc<ServerState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<ThreadSearchResponse>, ApiError> {
    let limit = match params.get("limit") {
        None => DEFAULT_SEARCH_LIMIT,
        Some(raw) => {
            let parsed = raw.trim().parse::<i64>().map_err(|_| {
                ApiError::bad_request(ErrorCode::ValidationFailed, "limit must be an integer")
            })?;
            parsed.clamp(MIN_SEARCH_LIMIT, MAX_SEARCH_LIMIT)
        }
    };
    let project_ids = params
        .get("project_ids")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let query = params.get("q").map(String::as_str).unwrap_or_default();
    let response = state
        .storage
        .search_threads(query, &project_ids, limit)
        .await?;
    Ok(Json(response))
}

/// Every background task still running on this host, across all threads.
pub(crate) async fn list_running_background_tasks(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<RunningBackgroundTasksResponse>, ApiError> {
    let background_tasks = state.storage.list_running_background_tasks().await?;
    Ok(Json(RunningBackgroundTasksResponse { background_tasks }))
}

/// Every Agent Team worker across all threads on this host, including finished ones.
pub(crate) async fn list_agent_team_workers(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<AgentTeamWorkersResponse>, ApiError> {
    let workers = state.storage.list_all_agent_team_workers().await?;
    Ok(Json(AgentTeamWorkersResponse { workers }))
}
