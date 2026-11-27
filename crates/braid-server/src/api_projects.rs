//! Project, thread and turn listings plus project registration.
//!
//! Every listing goes through a parameterized `Storage` query, so a path segment is always data
//! and never part of the statement text.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use braid_protocol::domain::Project;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    CreateProjectRequest, ProjectsResponse, ThreadsResponse, TurnsResponse, UpdateProjectRequest,
};

use crate::router::ApiError;
use crate::state::ServerState;

/// List every registered project.
pub(crate) async fn list_projects(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ProjectsResponse>, ApiError> {
    let projects = state.storage.list_projects().await?;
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

/// Update one project's durable settings.
///
/// An absent field leaves the stored value untouched, so an empty body is an idempotent read of
/// the current projection. A body that is not valid JSON or carries a wrong value type is a
/// validation failure rather than a parse error leaking the extractor's own text.
pub(crate) async fn update_project(
    State(state): State<Arc<ServerState>>,
    Path(project_id): Path<String>,
    body: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> Result<Json<Project>, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    match body.auto_worktree {
        Some(auto_worktree) => {
            let project = state
                .storage
                .set_project_auto_worktree(&project_id, auto_worktree)
                .await?;
            Ok(Json(project))
        }
        None => {
            let project = state
                .storage
                .list_projects()
                .await?
                .into_iter()
                .find(|project| project.project_id == project_id)
                .ok_or_else(|| ApiError::not_found("project not found"))?;
            Ok(Json(project))
        }
    }
}

/// List the threads of one project.
///
/// An absent identifier that could name a stored project is reported as not found, so a mistyped
/// or stale identifier is distinguishable from a project that simply has no threads yet. A path
/// segment outside the identifier alphabet cannot be a project identifier, so it addresses nothing
/// and is answered with an empty listing.
pub(crate) async fn list_threads(
    State(state): State<Arc<ServerState>>,
    Path(project_id): Path<String>,
) -> Result<Json<ThreadsResponse>, ApiError> {
    let known = state
        .storage
        .list_projects()
        .await?
        .iter()
        .any(|project| project.project_id == project_id);
    if !known && is_project_identifier(&project_id) {
        return Err(ApiError::not_found("project not found"));
    }
    let threads = state.storage.list_threads(&project_id).await?;
    Ok(Json(ThreadsResponse { threads }))
}

/// Whether `value` has the URL-safe token shape a stored project identifier uses.
fn is_project_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// List the turns of one thread.
pub(crate) async fn list_turns(
    State(state): State<Arc<ServerState>>,
    Path(thread_id): Path<String>,
) -> Result<Json<TurnsResponse>, ApiError> {
    let turns = state.storage.list_turns(&thread_id).await?;
    Ok(Json(TurnsResponse { turns }))
}
