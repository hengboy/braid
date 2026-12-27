//! Authenticated read-only HTTP endpoints for Agent Team role profiles and run worktrees.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use braid_core::auth::AuthContext;
use braid_core::runtime::agent_team_roles;
use braid_git::{WorktreeDiffRequest, worktree_diff};
use braid_protocol::domain::{WorkspaceKind, WorkspaceStatus};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::PaginatedDiffResponse;
use braid_protocol::rpc::AgentTeamRoleListResult;

use crate::api_git;
use crate::router::{ApiError, RateLimitClass, RateLimiter};
use crate::state::ServerState;

fn ensure_agent_team_plugin_active(state: &ServerState) -> Result<(), ApiError> {
    if state.agent_team_plugin_active() {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::CONFLICT,
        ErrorCode::InvalidState,
        "plugin_disabled: Agent Team plugin is disabled or not installed",
    ))
}

pub(crate) async fn list_roles(
    State(state): State<Arc<ServerState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<AgentTeamRoleListResult>, ApiError> {
    ensure_agent_team_plugin_active(&state)?;
    let scope_kind = params
        .get("scope_kind")
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let project_id = params
        .get("project_id")
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let thread_id = params
        .get("thread_id")
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty());

    let (effective_project_id, effective_thread_id) = match scope_kind {
        None => (project_id, thread_id),
        Some("global") => {
            if project_id.is_some() || thread_id.is_some() {
                return Err(ApiError::bad_request(
                    ErrorCode::ValidationFailed,
                    "project_id and thread_id must not be set when scope_kind is `global`",
                ));
            }
            (None, None)
        }
        Some("project") => {
            if project_id.is_none() {
                return Err(ApiError::bad_request(
                    ErrorCode::ValidationFailed,
                    "project_id is required when scope_kind is `project`",
                ));
            }
            if thread_id.is_some() {
                return Err(ApiError::bad_request(
                    ErrorCode::ValidationFailed,
                    "thread_id must not be set when scope_kind is `project`",
                ));
            }
            (project_id, None)
        }
        Some("thread") => {
            if thread_id.is_none() {
                return Err(ApiError::bad_request(
                    ErrorCode::ValidationFailed,
                    "thread_id is required when scope_kind is `thread`",
                ));
            }
            (project_id, thread_id)
        }
        Some(_) => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "scope_kind must be `global`, `project`, or `thread`",
            ));
        }
    };

    let roles = agent_team_roles::load_effective_roles(
        &state.storage,
        state.providers.as_ref(),
        effective_project_id,
        effective_thread_id,
    )
    .await?;

    Ok(Json(AgentTeamRoleListResult { roles }))
}

/// Read the changed files and unified patches of one Agent Team child run's worktree.
pub(crate) async fn agent_team_run_diff(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath((thread_id, run_id)): UrlPath<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<PaginatedDiffResponse>, ApiError> {
    ensure_agent_team_plugin_active(&state)?;
    limiter.check(RateLimitClass::Diff, &context)?;
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    let run = state
        .storage
        .get_agent_team_run(&run_id)
        .await?
        .filter(|run| run.parent_thread_id == thread.thread_id)
        .ok_or_else(|| ApiError::not_found("agent_team run not found"))?;
    let workspace = state
        .storage
        .get_workspace(&run.workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("agent_team worktree workspace not found"))?;
    if workspace.project_id != thread.project_id {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "agent_team worktree does not belong to this thread's project",
        ));
    }
    if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "a agent_team worktree diff requires an active isolated worktree",
        ));
    }
    let worktree_path = PathBuf::from(&workspace.worktree_path);
    if !worktree_path.is_dir() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "the agent_team worktree directory no longer exists",
        ));
    }
    let project = state
        .storage
        .get_project(&thread.project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))?;
    let file_path = params
        .get("file_path")
        .filter(|value| !value.is_empty())
        .cloned();
    let limit = match params.get("limit") {
        None => Some(api_git::MAX_DIFF_FILES),
        Some(raw) => Some(
            raw.parse::<u32>()
                .ok()
                .filter(|limit| *limit >= 1)
                .ok_or_else(|| {
                    ApiError::bad_request(ErrorCode::ValidationFailed, "limit must be >= 1")
                })?
                .min(api_git::MAX_DIFF_FILES),
        ),
    };
    let cursor = match params.get("cursor") {
        None => 0,
        Some(raw) => raw.parse::<u64>().map_err(|_| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "cursor must be a file offset")
        })?,
    };
    let include_patches = match params.get("include_patches").map(String::as_str) {
        None | Some("1" | "true") => true,
        Some("0" | "false") => false,
        Some(other) => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("include_patches must be true or false, got `{other}`"),
            ));
        }
    };
    let page = worktree_diff(WorktreeDiffRequest {
        project_root: PathBuf::from(project.root_path),
        worktree_path,
        base_ref: workspace.base_branch.clone(),
        file_path,
        limit,
        cursor,
        include_patches,
    })
    .await
    .map_err(api_git::git_error)?;
    api_git::ensure_diff_patch_bound(&page)?;
    Ok(Json(page))
}
