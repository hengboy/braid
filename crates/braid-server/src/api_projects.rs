//! Project, thread and turn listings plus project registration.
//!
//! The projections are read through one JSON aggregate per table so a listing needs a single
//! reader-pool query and never holds a transaction open while a response is serialised.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use braid_protocol::domain::{Project, Thread, Turn};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    CreateProjectRequest, ProjectsResponse, ThreadsResponse, TurnsResponse,
};
use serde::de::DeserializeOwned;

use crate::router::ApiError;
use crate::state::ServerState;

const PROJECTS_SQL: &str = "SELECT COALESCE(json_group_array(json_object(\
     'project_id', project_id, 'name', name, 'root_path', root_path, \
     'default_branch', default_branch, 'created_at', created_at, 'updated_at', updated_at\
     )), '[]') FROM (SELECT * FROM proj_projects ORDER BY created_at, project_id)";

const THREADS_SQL: &str = "SELECT COALESCE(json_group_array(json_object(\
     'thread_id', thread_id, 'project_id', project_id, 'workspace_id', workspace_id, \
     'title', title, 'status', status, 'provider', provider, \
     'provider_session_id', provider_session_id, 'model', model, \
     'reasoning_effort', reasoning_effort, 'permission_mode', permission_mode, \
     'interaction_mode', interaction_mode, \
     'queue_held', CASE WHEN queue_held <> 0 THEN json('true') ELSE json('false') END, \
     'last_event_seq', last_event_seq, 'updated_at', updated_at\
     )), '[]') FROM (SELECT * FROM proj_threads WHERE project_id = {project_id} \
     ORDER BY updated_at DESC)";

const TURNS_SQL: &str = "SELECT COALESCE(json_group_array(json_object(\
     'turn_id', turn_id, 'thread_id', thread_id, 'ordinal', ordinal, 'status', status, \
     'queue_position', queue_position, 'steer_when_ready_turn_id', steer_when_ready_turn_id, \
     'provider', provider, 'model', model, 'reasoning_effort', reasoning_effort, \
     'user_message', json(user_message_json), \
     'usage', CASE WHEN usage_json IS NULL THEN NULL ELSE json(usage_json) END, \
     'error_code', error_code, 'created_at', created_at, 'started_at', started_at, \
     'finished_at', finished_at\
     )), '[]') FROM (SELECT * FROM proj_turns WHERE thread_id = {thread_id} ORDER BY ordinal)";

/// List every registered project.
pub(crate) async fn list_projects(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ProjectsResponse>, ApiError> {
    let projects = load::<Project>(&state, PROJECTS_SQL).await?;
    Ok(Json(ProjectsResponse { projects }))
}

/// Register a project, defaulting its branch to `main` when none was supplied.
pub(crate) async fn create_project(
    State(state): State<Arc<ServerState>>,
    Json(body): Json<CreateProjectRequest>,
) -> Result<Json<Project>, ApiError> {
    if body.root_path.trim().is_empty() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "root_path is required",
        ));
    }
    let branch = if body.default_branch.trim().is_empty() {
        "main"
    } else {
        body.default_branch.trim()
    };
    let project = state
        .storage
        .create_project(body.name.trim(), body.root_path.trim(), branch)
        .await?;
    Ok(Json(project))
}

/// List the threads of one project.
pub(crate) async fn list_threads(
    State(state): State<Arc<ServerState>>,
    Path(project_id): Path<String>,
) -> Result<Json<ThreadsResponse>, ApiError> {
    let sql = THREADS_SQL.replace("{project_id}", &sql_text(&project_id));
    let threads = load::<Thread>(&state, &sql).await?;
    Ok(Json(ThreadsResponse { threads }))
}

/// List the turns of one thread.
pub(crate) async fn list_turns(
    State(state): State<Arc<ServerState>>,
    Path(thread_id): Path<String>,
) -> Result<Json<TurnsResponse>, ApiError> {
    let sql = TURNS_SQL.replace("{thread_id}", &sql_text(&thread_id));
    let turns = load::<Turn>(&state, &sql).await?;
    Ok(Json(TurnsResponse { turns }))
}

/// Quote `value` as a SQLite text literal, doubling any embedded quote.
///
/// The listing runs through a single JSON aggregate that takes no bound parameters, so the path
/// segment reaches the query as a literal; quoting keeps it data instead of SQL.
fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Read and decode the single JSON array produced by one aggregate query.
async fn load<T: DeserializeOwned>(state: &ServerState, sql: &str) -> Result<Vec<T>, ApiError> {
    let rows = state
        .storage
        .read_string_column(sql)
        .await
        .map_err(ApiError::from)?;
    let raw = rows.first().map(String::as_str).unwrap_or("[]");
    serde_json::from_str(raw)
        .map_err(|error| ApiError::from(braid_core::error::CoreError::Serialization(error)))
}
