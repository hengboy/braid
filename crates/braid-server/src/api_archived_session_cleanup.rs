//! Archived-session cleanup rules, manual cleanup and the hourly retention scheduler.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use braid_core::now_ms;
use braid_core::ports::{AdapterError, ProviderSessionCleanup};
use braid_protocol::domain::{Thread, WorkspaceKind, WorkspaceStatus};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    ArchivedSessionCleanupItem, ArchivedSessionCleanupResponse, ArchivedSessionCleanupRules,
    UpdateArchivedSessionCleanupRulesRequest,
};
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus};

use crate::router::ApiError;
use crate::state::ServerState;

const DAY_MS: i64 = 86_400_000;
/// Budget one provider session cleanup may spend before it is reported as failed.
const PROVIDER_CLEANUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Read the host-wide archived-session cleanup rules.
pub(crate) async fn get_archived_session_cleanup_rules(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ArchivedSessionCleanupRules>, ApiError> {
    Ok(Json(
        state.storage.get_archived_session_cleanup_rules().await?,
    ))
}

/// Patch the host-wide archived-session cleanup rules after validating the retention bound.
pub(crate) async fn update_archived_session_cleanup_rules(
    State(state): State<Arc<ServerState>>,
    body: Result<Json<UpdateArchivedSessionCleanupRulesRequest>, JsonRejection>,
) -> Result<Json<ArchivedSessionCleanupRules>, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    if body.retention_days < 1 || body.retention_days > 3650 {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "retention_days must be between 1 and 3650",
        ));
    }
    let rules = state
        .storage
        .set_archived_session_cleanup_rules(body.enabled, body.retention_days, now_ms())
        .await?;
    Ok(Json(rules))
}

/// Manually clean every archived session past the current retention period.
///
/// The manual trigger ignores `enabled`, so an operator can still run an explicit retention pass
/// while the automatic scheduler is switched off.
pub(crate) async fn cleanup_expired_archived_sessions(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ArchivedSessionCleanupResponse>, ApiError> {
    let rules = state.storage.get_archived_session_cleanup_rules().await?;
    Ok(Json(cleanup_expired_with_rules(&state, &rules).await?))
}

/// Manually clean one archived session regardless of its retention age.
pub(crate) async fn cleanup_archived_session(
    State(state): State<Arc<ServerState>>,
    Path(thread_id): Path<String>,
) -> Result<Json<ArchivedSessionCleanupResponse>, ApiError> {
    let guard = state.archived_session_cleanup_lock.lock().await;
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    if thread.archived_at.is_none() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "only archived sessions can be cleaned",
        ));
    }
    let item = cleanup_archived_thread_locked(&state, &thread, None).await;
    drop(guard);
    Ok(Json(cleanup_response(vec![item])))
}

/// Run one automatic cleanup pass, honoring `rules.enabled`.
pub async fn run_archived_session_cleanup_once(
    state: &Arc<ServerState>,
) -> Result<ArchivedSessionCleanupResponse, ApiError> {
    let rules = state.storage.get_archived_session_cleanup_rules().await?;
    if !rules.enabled {
        return Ok(ArchivedSessionCleanupResponse::default());
    }
    cleanup_expired_with_rules(state, &rules).await
}

/// Background loop checking the retention rules once an hour.
pub fn spawn_archived_session_cleanup_scheduler(
    state: Arc<ServerState>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        interval.tick().await;
        loop {
            interval.tick().await;
            match run_archived_session_cleanup_once(&state).await {
                Ok(response) => {
                    if response.failed_threads > 0 {
                        tracing::warn!(
                            failed_threads = response.failed_threads,
                            deleted_threads = response.deleted_threads,
                            "archived session cleanup completed with failures"
                        );
                    }
                }
                Err(_) => {
                    tracing::debug!("archived session cleanup scheduler pass failed");
                }
            }
        }
    })
}

/// Run one retention pass over archived threads against already-read `rules`.
async fn cleanup_expired_with_rules(
    state: &Arc<ServerState>,
    rules: &ArchivedSessionCleanupRules,
) -> Result<ArchivedSessionCleanupResponse, ApiError> {
    let _guard = state.archived_session_cleanup_lock.lock().await;
    let now = now_ms();
    let retention_ms = i64::from(rules.retention_days).saturating_mul(DAY_MS);
    let cutoff = now.saturating_sub(retention_ms);
    let archived = state.storage.list_archived_threads().await?;
    let mut items = Vec::new();
    for thread in archived {
        if thread
            .archived_at
            .is_some_and(|archived_at| archived_at <= cutoff)
        {
            items.push(cleanup_archived_thread_locked(state, &thread, Some(cutoff)).await);
        }
    }
    Ok(cleanup_response(items))
}

/// Delete one archived Braid thread, then best-effort clean its provider session and worktree.
///
/// The caller must hold `archived_session_cleanup_lock` so manual and scheduled passes never
/// delete the same thread concurrently.
async fn cleanup_archived_thread_locked(
    state: &Arc<ServerState>,
    thread: &Thread,
    archived_before: Option<i64>,
) -> ArchivedSessionCleanupItem {
    let now = now_ms();
    let provider_session_id = thread
        .provider_session_id
        .as_deref()
        .map(str::trim)
        .filter(|session_id| !session_id.is_empty())
        .map(str::to_owned);
    let mut item = ArchivedSessionCleanupItem {
        thread_id: thread.thread_id.clone(),
        title: thread.title.clone(),
        provider: thread.provider.clone(),
        provider_session_id: provider_session_id.clone(),
        provider_status: "skipped".to_owned(),
        provider_detail: None,
        worktree_status: "skipped".to_owned(),
        worktree_detail: None,
        thread_deleted: false,
        error: None,
    };

    let cleanup_envelope = CommandEnvelope {
        command_id: format!("archived-cleanup-{}-{}", thread.thread_id, now),
        command: Command::ThreadCleanup {
            thread_id: thread.thread_id.clone(),
            archived_before,
        },
    };
    match state.runtime.submit(cleanup_envelope).await {
        Ok(response) if response.error.is_none() && response.status == CommandStatus::Accepted => {
            item.thread_deleted = true;
        }
        Ok(response) => {
            item.error = Some(match response.error {
                Some(error) => error.message,
                None => format!(
                    "thread delete was not accepted (status: {:?})",
                    response.status
                ),
            });
            return item;
        }
        Err(error) => {
            item.error = Some(error.to_string());
            return item;
        }
    }

    let (provider_status, provider_detail) =
        cleanup_provider_session(state, &thread.provider, provider_session_id.as_deref()).await;
    item.provider_status = provider_status;
    item.provider_detail = provider_detail;

    let (worktree_status, worktree_detail) = cleanup_worktree(state, thread, now).await;
    item.worktree_status = worktree_status;
    item.worktree_detail = worktree_detail;

    item
}

/// Best-effort removal of the provider's local records for one thread session.
async fn cleanup_provider_session(
    state: &Arc<ServerState>,
    provider: &str,
    session_id: Option<&str>,
) -> (String, Option<String>) {
    let Some(session_id) = session_id else {
        return ("none".to_owned(), None);
    };
    let Some(adapter) = state.providers.get(provider) else {
        return (
            "unsupported".to_owned(),
            Some("provider adapter is not registered".to_owned()),
        );
    };
    match tokio::time::timeout(
        PROVIDER_CLEANUP_TIMEOUT,
        adapter.delete_session_records(&state.home_dir, session_id),
    )
    .await
    {
        Err(_) => (
            "failed".to_owned(),
            Some("provider session cleanup timed out".to_owned()),
        ),
        Ok(Ok(ProviderSessionCleanup::Deleted { removed })) => (
            "deleted".to_owned(),
            Some(format!("removed {removed} record(s)")),
        ),
        Ok(Ok(ProviderSessionCleanup::NotFound)) => ("not_found".to_owned(), None),
        Ok(Ok(ProviderSessionCleanup::Unsupported)) => ("unsupported".to_owned(), None),
        Ok(Err(AdapterError::Unsupported(message))) => ("unsupported".to_owned(), Some(message)),
        Ok(Err(error)) => ("failed".to_owned(), Some(error.to_string())),
    }
}

/// Best-effort removal of the thread's isolated worktree once the Braid thread is gone.
async fn cleanup_worktree(
    state: &Arc<ServerState>,
    thread: &Thread,
    now: i64,
) -> (String, Option<String>) {
    let workspace = match state.storage.get_workspace(&thread.workspace_id).await {
        Ok(Some(workspace)) => workspace,
        Ok(None) => {
            return ("skipped".to_owned(), Some("workspace not found".to_owned()));
        }
        Err(error) => return ("failed".to_owned(), Some(error.to_string())),
    };
    if workspace.kind != WorkspaceKind::Worktree {
        return (
            "skipped".to_owned(),
            Some("workspace is not an isolated worktree".to_owned()),
        );
    }
    if workspace.status != WorkspaceStatus::Active {
        return (
            "skipped".to_owned(),
            Some("workspace is not active".to_owned()),
        );
    }
    match state
        .storage
        .list_threads_for_resources(&workspace.project_id)
        .await
    {
        Ok(threads) => {
            if threads
                .iter()
                .any(|remaining| remaining.workspace_id == thread.workspace_id)
            {
                return (
                    "skipped".to_owned(),
                    Some("workspace is shared with another thread".to_owned()),
                );
            }
        }
        Err(error) => return ("failed".to_owned(), Some(error.to_string())),
    }
    let envelope = CommandEnvelope {
        command_id: format!("archived-worktree-clean-{}-{}", thread.thread_id, now),
        command: Command::WorkspaceClean {
            project_id: workspace.project_id.clone(),
            workspace_id: thread.workspace_id.clone(),
            force: true,
        },
    };
    match state.runtime.submit(envelope).await {
        Ok(response) if response.error.is_none() && response.status == CommandStatus::Accepted => {
            ("deleted".to_owned(), None)
        }
        Ok(response) => {
            let message = match response.error {
                Some(error) => error.message,
                None => format!(
                    "workspace clean was not accepted (status: {:?})",
                    response.status
                ),
            };
            ("failed".to_owned(), Some(message))
        }
        Err(error) => ("failed".to_owned(), Some(error.to_string())),
    }
}

/// Fold items into the response counters reported to clients.
fn cleanup_response(items: Vec<ArchivedSessionCleanupItem>) -> ArchivedSessionCleanupResponse {
    let deleted_threads = items.iter().filter(|item| item.thread_deleted).count() as u32;
    let failed_threads = items
        .iter()
        .filter(|item| {
            !item.thread_deleted
                || item.provider_status == "failed"
                || item.provider_status == "unsupported"
                || item.worktree_status == "failed"
        })
        .count() as u32;
    ArchivedSessionCleanupResponse {
        items,
        deleted_threads,
        failed_threads,
    }
}
