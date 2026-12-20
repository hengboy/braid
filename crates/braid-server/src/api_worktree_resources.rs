//! Worktree resource manager reads and host-wide cleanup rules.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use braid_protocol::domain::{WorkspaceKind, WorkspaceStatus, WorktreeRisk};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    UpdateWorktreeCleanupRulesRequest, WorktreeCleanupRules, WorktreeResource,
    WorktreeResourcesResponse,
};
use braid_protocol::rpc::{Command, CommandEnvelope};

use crate::router::ApiError;
use crate::state::ServerState;

const DAY_MS: i64 = 86_400_000;

/// List every visible workspace with bounded disk and Git risk measurements plus active rules.
pub(crate) async fn list_worktree_resources(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<WorktreeResourcesResponse>, ApiError> {
    let (worktrees, rules) = build_worktree_resources(&state).await?;
    Ok(Json(WorktreeResourcesResponse { worktrees, rules }))
}

/// Read only the current cleanup rules.
pub(crate) async fn get_worktree_cleanup_rules(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<WorktreeCleanupRules>, ApiError> {
    Ok(Json(state.storage.get_worktree_cleanup_rules().await?))
}

/// Patch the host-wide cleanup rules after validating the quiet-period bound.
pub(crate) async fn update_worktree_cleanup_rules(
    State(state): State<Arc<ServerState>>,
    body: Result<Json<UpdateWorktreeCleanupRulesRequest>, JsonRejection>,
) -> Result<Json<WorktreeCleanupRules>, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    if body.idle_days < 1 || body.idle_days > 3650 {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "idle_days must be between 1 and 3650",
        ));
    }
    let rules = state
        .storage
        .set_worktree_cleanup_rules(body.enabled, body.idle_days, braid_core::now_ms())
        .await?;
    Ok(Json(rules))
}

async fn build_worktree_resources(
    state: &ServerState,
) -> Result<(Vec<WorktreeResource>, WorktreeCleanupRules), ApiError> {
    let rules = state.storage.get_worktree_cleanup_rules().await?;
    let projects = state.storage.list_projects().await?;
    let mut rows = Vec::new();
    for project in projects {
        let workspaces = state.storage.list_workspaces(&project.project_id).await?;
        let threads = state
            .storage
            .list_threads_for_resources(&project.project_id)
            .await?;
        for workspace in workspaces {
            if workspace.status == WorkspaceStatus::Cleaned {
                continue;
            }
            let thread = threads
                .iter()
                .find(|thread| thread.workspace_id == workspace.workspace_id);
            let archived = workspace.status == WorkspaceStatus::Archived
                || thread.and_then(|row| row.archived_at).is_some();
            let last_activity_ms = thread
                .map(|row| row.updated_at.max(workspace.updated_at))
                .unwrap_or(workspace.updated_at);
            let (size_bytes, dirty_files, unmerged_commits) =
                if workspace.kind == WorkspaceKind::Main {
                    (0, 0, 0)
                } else {
                    let path = PathBuf::from(&workspace.worktree_path);
                    let default_branch = project.default_branch.clone();
                    let base_branch = workspace.base_branch.clone().unwrap_or(default_branch);
                    tokio::task::spawn_blocking(move || {
                        let usage = braid_git::worktree_resource_usage(&path, &base_branch);
                        (usage.size_bytes, usage.dirty_files, usage.unmerged_commits)
                    })
                    .await
                    .unwrap_or((0, 0, 0))
                };
            let risk = if workspace.kind == WorkspaceKind::Main {
                WorktreeRisk::Main
            } else if dirty_files > 0 {
                WorktreeRisk::Dirty
            } else if unmerged_commits > 0 {
                WorktreeRisk::Unmerged
            } else {
                WorktreeRisk::Safe
            };
            rows.push(WorktreeResource {
                workspace_id: workspace.workspace_id.clone(),
                project_id: project.project_id.clone(),
                project_name: project.name.clone(),
                branch_name: workspace.branch_name.clone(),
                thread_id: thread.map(|row| row.thread_id.clone()),
                thread_title: thread.map(|row| row.title.clone()),
                kind: workspace.kind,
                workspace_status: workspace.status,
                archived,
                size_bytes,
                dirty_files,
                unmerged_commits,
                last_activity_ms,
                risk,
                eligible: workspace.kind == WorkspaceKind::Worktree
                    && workspace.status == WorkspaceStatus::Active,
            });
        }
    }
    Ok((rows, rules))
}

/// Run one automatic cleanup pass, submitting `workspace_clean` commands for matching rows.
pub async fn run_cleanup_rules_once(state: &Arc<ServerState>) -> Result<usize, ApiError> {
    let (rows, rules) = build_worktree_resources(state).await?;
    if !rules.enabled {
        return Ok(0);
    }
    let now = braid_core::now_ms();
    let threshold = i64::from(rules.idle_days).saturating_mul(DAY_MS);
    let mut cleaned = 0;
    for row in rows {
        if !row.eligible
            || !row.archived
            || row.risk == WorktreeRisk::Dirty
            || row.risk == WorktreeRisk::Main
            || now.saturating_sub(row.last_activity_ms) < threshold
        {
            continue;
        }
        let envelope = CommandEnvelope {
            command_id: format!("automation-clean-{}-{}", row.workspace_id, now),
            command: Command::WorkspaceClean {
                project_id: row.project_id.clone(),
                workspace_id: row.workspace_id.clone(),
                force: false,
            },
        };
        match state.runtime.submit(envelope).await {
            Ok(response) if response.error.is_none() => cleaned += 1,
            Ok(response) => tracing::debug!(
                workspace_id = %row.workspace_id,
                error = ?response.error,
                "automatic worktree cleanup was rejected"
            ),
            Err(error) => tracing::warn!(
                %error,
                workspace_id = %row.workspace_id,
                "automatic worktree cleanup command failed"
            ),
        }
    }
    Ok(cleaned)
}

/// Background loop checking the opt-in cleanup rules once an hour.
pub fn spawn_worktree_cleanup_scheduler(state: Arc<ServerState>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        interval.tick().await;
        loop {
            interval.tick().await;
            if run_cleanup_rules_once(&state).await.is_err() {
                tracing::debug!("worktree cleanup scheduler pass failed");
            }
        }
    })
}
