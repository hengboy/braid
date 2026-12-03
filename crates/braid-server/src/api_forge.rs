//! Read-only project forge listings with an explicit per-project unavailable state.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use braid_core::ports::ForgeReadRequest;
use braid_protocol::http::{ProjectIssues, ProjectPullRequests};

use crate::router::ApiError;
use crate::state::ServerState;

/// List the live open pull requests of one project.
///
/// A missing project is `404`. A forge failure is a successful read with `unavailable: true` and an
/// empty list, so one broken repository never fails the whole page.
pub(crate) async fn pull_requests(
    State(state): State<Arc<ServerState>>,
    Path(project_id): Path<String>,
) -> Result<Json<ProjectPullRequests>, ApiError> {
    let project = project(&state, &project_id).await?;
    let request = ForgeReadRequest {
        project_id: project_id.clone(),
        repository_root: PathBuf::from(project.root_path),
    };
    let (pull_requests, unavailable) = match state.ports.forge.pull_requests(request).await {
        Ok(rows) => (rows, false),
        Err(error) => {
            tracing::debug!(%project_id, %error, "pull request read is unavailable");
            (Vec::new(), true)
        }
    };
    Ok(Json(ProjectPullRequests {
        project_id,
        pull_requests,
        unavailable,
    }))
}

/// List the live open issues of one project with the same degradation contract.
pub(crate) async fn issues(
    State(state): State<Arc<ServerState>>,
    Path(project_id): Path<String>,
) -> Result<Json<ProjectIssues>, ApiError> {
    let project = project(&state, &project_id).await?;
    let request = ForgeReadRequest {
        project_id: project_id.clone(),
        repository_root: PathBuf::from(project.root_path),
    };
    let (issues, unavailable) = match state.ports.forge.issues(request).await {
        Ok(rows) => (rows, false),
        Err(error) => {
            tracing::debug!(%project_id, %error, "issue read is unavailable");
            (Vec::new(), true)
        }
    };
    Ok(Json(ProjectIssues {
        project_id,
        issues,
        unavailable,
    }))
}

/// Resolve a project that a forge read can address.
async fn project(
    state: &ServerState,
    project_id: &str,
) -> Result<braid_protocol::domain::Project, ApiError> {
    state
        .storage
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))
}
