//! Authenticated HTTP endpoints for Agent Team agents, playbooks and worker worktrees.
//!
//! Every endpoint here belongs to the `braid.agent-team` plugin surface and is refused while the
//! plugin is disabled or not installed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use braid_core::auth::AuthContext;
use braid_core::runtime::agent_team_agents;
use braid_core::runtime::agent_team_playbooks;
use braid_git::{WorktreeDiffRequest, worktree_diff};
use braid_protocol::domain::{WorkspaceKind, WorkspaceStatus};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::PaginatedDiffResponse;
use braid_protocol::rpc::{AgentTeamAgentListResult, AgentTeamPlaybookListResult};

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

/// List the effective global Agent Team agent profiles.
pub(crate) async fn list_agents(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<AgentTeamAgentListResult>, ApiError> {
    ensure_agent_team_plugin_active(&state)?;
    let agents = agent_team_agents::load_effective_agents(&state.storage, state.providers.as_ref())
        .await?
        .into_iter()
        .map(agent_team_agents::public_agent_profile)
        .collect();

    Ok(Json(AgentTeamAgentListResult { agents }))
}

/// List the built-in and custom Agent Team playbooks.
pub(crate) async fn list_playbooks(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<AgentTeamPlaybookListResult>, ApiError> {
    ensure_agent_team_plugin_active(&state)?;
    Ok(Json(AgentTeamPlaybookListResult {
        playbooks: agent_team_playbooks::builtin_playbook_definitions(),
    }))
}

/// Read the changed files and unified patches of one Agent Worker's worktree.
pub(crate) async fn agent_team_worker_diff(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath((thread_id, worker_id)): UrlPath<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<PaginatedDiffResponse>, ApiError> {
    ensure_agent_team_plugin_active(&state)?;
    limiter.check(RateLimitClass::Diff, &context)?;
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    let worker = state
        .storage
        .get_agent_team_worker(&worker_id)
        .await?
        .filter(|worker| worker.parent_thread_id == thread.thread_id)
        .ok_or_else(|| ApiError::not_found("agent_team worker not found"))?;
    let workspace = state
        .storage
        .get_workspace(&worker.workspace_id)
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
            "an agent_team worktree diff requires an active isolated worktree",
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
