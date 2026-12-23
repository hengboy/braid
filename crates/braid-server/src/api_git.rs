//! Workspace, checkpoint, Quick Action, paginated diff, pull-request and commit-message endpoints.
//!
//! Every handler starts from an authenticated route, verifies that the addressed project,
//! workspace or thread exists and belongs together, and only then reads durable state or asks the
//! Git adapter for a diff. A cleaned workspace keeps serving historical checkpoint diffs because
//! they resolve against the shared project repository rather than the removed working tree.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, Path as UrlPath, Query, State};
use axum::http::StatusCode;
use braid_core::auth::AuthContext;
use braid_core::error::CoreError;
use braid_core::runtime::handoff::generate_commit_message;
use braid_core::runtime::worker::OutboxWorker;
use braid_core::trust::{
    TrustStore, canonical_sha256, parse_workspace_config, workspace_config_path,
};
use braid_git::{DiffRequest, GitError};
use braid_protocol::domain::{
    CheckpointRecord, QuickActionCommand, QuickActionSummary, Workspace, WorkspaceKind,
    WorkspaceStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    CheckpointsResponse, CommitMessageRequest, CommitMessageResponse, PaginatedDiffResponse,
    ProjectBranch, ProjectBranchesResponse, ProjectRepositoryResponse, PtyCreateRequest,
    PtySessionInfo, PtySessionsResponse, PullRequestRecord, PullRequestState, PullRequestsResponse,
    PushPreviewResponse, QuickActionsResponse, WorkspacesResponse,
};
use braid_pty::PtyError;

use crate::router::{ApiError, RateLimitClass, RateLimiter};
use crate::state::ServerState;

/// Terminal width used when a create request omits `cols`.
const DEFAULT_PTY_COLS: u16 = 80;
/// Terminal height used when a create request omits `rows`.
const DEFAULT_PTY_ROWS: u16 = 24;
/// Commits returned by one push preview page.
const PUSH_PREVIEW_LIMIT: usize = 20;
/// Largest number of changed files one diff response may carry, even when `limit` is omitted or
/// larger. A caller that needs more pages past `next_cursor`.
pub(crate) const MAX_DIFF_FILES: u32 = 200;
/// Largest total patch bytes one diff response may carry before it is refused as too large.
const MAX_DIFF_PATCH_BYTES: usize = 4 * 1024 * 1024;
/// Outbox effect type that refreshes one thread's pull request stack.
const SYNC_PR_EFFECT: &str = "sync_pr";
/// Lease the enqueued effect is claimed under, matching the runtime's own outbox lease.
const SYNC_PR_LEASE: Duration = Duration::from_secs(30);
/// Attempts one enqueued pull request sync may take before it is parked.
const SYNC_PR_RETRIES: u32 = 3;

/// List the workspaces of one project.
///
/// The main checkout's branch is read from Git when the working tree still answers, because a
/// checkout may have moved since the row was written; an unreadable repository keeps the stored
/// branch instead of failing the listing.
pub(crate) async fn list_workspaces(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
) -> Result<Json<WorkspacesResponse>, ApiError> {
    let project = require_project(&state, &project_id).await?;
    let mut workspaces = state.storage.list_workspaces(&project_id).await?;
    refresh_main_branch(&mut workspaces, &project.root_path).await;
    Ok(Json(WorkspacesResponse { workspaces }))
}

/// Report whether one project's root is a Git repository this host can isolate worktrees from.
///
/// The probe reads the working tree instead of a stored flag, so a directory that gains a
/// repository later starts answering `true` without re-registering the project. The same probe
/// reports the repository's `origin` remote when one is configured.
pub(crate) async fn project_repository(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
) -> Result<Json<ProjectRepositoryResponse>, ApiError> {
    let project = require_project(&state, &project_id).await?;
    let root = PathBuf::from(&project.root_path);
    let (is_repository, remote_url) = tokio::task::spawn_blocking(move || {
        (
            braid_git::is_repository(&root),
            braid_git::origin_remote_url(&root),
        )
    })
    .await
    .unwrap_or((false, None));
    Ok(Json(ProjectRepositoryResponse {
        is_repository,
        remote_url,
    }))
}

/// Read-only snapshot of one project's local branches and their last usage hints.
///
/// The listing reads local refs and the `HEAD` reflog only, so the answer never waits on the
/// network. A project whose root is not a Git repository answers `is_repository: false` with an
/// empty branch list and its registered default branch.
pub(crate) async fn project_branches(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
) -> Result<Json<ProjectBranchesResponse>, ApiError> {
    let project = require_project(&state, &project_id).await?;
    let root = PathBuf::from(&project.root_path);
    let branches = tokio::task::spawn_blocking(move || {
        if !braid_git::is_repository(&root) {
            return Ok(None);
        }
        braid_git::list_local_branches(&root).map(Some)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "branch listing did not complete",
        )
    })?
    .map_err(git_error)?;
    let Some(mut branches) = branches else {
        return Ok(Json(ProjectBranchesResponse {
            is_repository: false,
            default_branch: project.default_branch,
            branches: Vec::new(),
        }));
    };
    // A repository whose refs name no conventional default (HEAD on `trunk`, for example) leaves
    // every row unmarked; the registered project branch then names the default when it exists.
    if !branches.iter().any(|branch| branch.is_default)
        && let Some(branch) = branches
            .iter_mut()
            .find(|branch| branch.name == project.default_branch)
    {
        branch.is_default = true;
    }
    // A stale registered default that does not exist locally must not be advertised when real
    // branches exist; the first local branch becomes the default instead.
    if !branches.iter().any(|branch| branch.is_default)
        && let Some(branch) = branches.first_mut()
    {
        branch.is_default = true;
    }
    let default_branch = branches
        .iter()
        .find(|branch| branch.is_default)
        .map(|branch| branch.name.clone())
        .unwrap_or_else(|| project.default_branch.clone());
    let branches = branches
        .into_iter()
        .map(|branch| ProjectBranch {
            name: branch.name,
            is_default: branch.is_default,
            last_used_at: branch.last_used_at,
            last_used_source: Some(branch.last_used_source.to_owned()),
        })
        .collect();
    Ok(Json(ProjectBranchesResponse {
        is_repository: true,
        default_branch,
        branches,
    }))
}

/// Replace the main workspace's stored branch with the checkout's current branch when readable.
async fn refresh_main_branch(workspaces: &mut [Workspace], root_path: &str) {
    let Some(main) = workspaces
        .iter_mut()
        .find(|workspace| workspace.kind == WorkspaceKind::Main)
    else {
        return;
    };
    let root = PathBuf::from(root_path);
    let branch = tokio::task::spawn_blocking(move || braid_git::current_branch(&root)).await;
    if let Ok(Ok(branch)) = branch {
        main.branch_name = branch;
    }
}

/// List the commits one checkout's `HEAD` would push to its origin remote.
///
/// The branch follows the working tree when it still answers, so a checkout that moved since the
/// workspace row was written reports its real branch; the probe only reads local refs, so the
/// answer never waits on the network.
pub(crate) async fn push_preview(
    State(state): State<Arc<ServerState>>,
    UrlPath(workspace_id): UrlPath<String>,
) -> Result<Json<PushPreviewResponse>, ApiError> {
    let workspace = state
        .storage
        .get_workspace(&workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    if workspace.status != WorkspaceStatus::Active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "a push preview requires an active workspace",
        ));
    }
    let root = PathBuf::from(&workspace.worktree_path);
    let stored_branch = workspace.branch_name;
    let preview = tokio::task::spawn_blocking(move || {
        let branch = braid_git::current_branch(&root).unwrap_or(stored_branch);
        braid_git::push_preview(&root, &branch, PUSH_PREVIEW_LIMIT)
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "push preview did not complete",
        )
    })?
    .map_err(git_error)?;
    Ok(Json(preview))
}

/// List the checkpoints a thread can restore or diff against.
///
/// The listing is derived from the thread's turns, so it stays readable through the same storage
/// API the runtime uses and includes both captured turn baselines and the hidden pre-rollback
/// baselines a completed rollback linked to a turn.
pub(crate) async fn list_checkpoints(
    State(state): State<Arc<ServerState>>,
    UrlPath(thread_id): UrlPath<String>,
) -> Result<Json<CheckpointsResponse>, ApiError> {
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    let mut seen = HashSet::new();
    let mut checkpoints = Vec::new();
    for turn in state.storage.list_turns(&thread.thread_id).await? {
        for checkpoint_id in [turn.checkpoint_id, turn.rolled_back_by_checkpoint_id]
            .into_iter()
            .flatten()
        {
            if !seen.insert(checkpoint_id.clone()) {
                continue;
            }
            let Some(info) = state.storage.get_checkpoint(&checkpoint_id).await? else {
                continue;
            };
            if info.thread_id != thread.thread_id {
                continue;
            }
            checkpoints.push(CheckpointRecord {
                checkpoint_id: info.checkpoint_id,
                thread_id: info.thread_id,
                turn_id: info.turn_id,
                kind: info.kind,
                created_at: info.created_at,
                skipped_files: serde_json::from_str(&info.skipped_files_json).unwrap_or_default(),
            });
        }
    }
    checkpoints.sort_by(|left, right| {
        right
            .created_at
            .cmp(&left.created_at)
            .then_with(|| right.checkpoint_id.cmp(&left.checkpoint_id))
    });
    Ok(Json(CheckpointsResponse { checkpoints }))
}

/// One row of a thread's persisted pull request stack.
///
/// The projection table stores the branch stack but no title, so a listed record carries an empty
/// title until a later sync persists the forge-reported one.
#[derive(serde::Deserialize)]
struct StoredPullRequest {
    number: i64,
    url: String,
    state: PullRequestState,
    base_branch: String,
    head_branch: String,
    stack_order: i64,
}

/// List the pull request stack a thread's branch chain opened.
///
/// The listing reads the projection the runtime persists after each sync, in stack order, so it
/// never waits on the forge and stays readable while the remote is unreachable.
pub(crate) async fn list_pull_requests(
    State(state): State<Arc<ServerState>>,
    UrlPath(thread_id): UrlPath<String>,
) -> Result<Json<PullRequestsResponse>, ApiError> {
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    // The projection rows are aggregated into one JSON document so the read needs no per-row
    // column decoding; the thread id is quoted as a SQLite string literal, never interpolated raw.
    let rows = state
        .storage
        .read_string_column(&format!(
            "SELECT COALESCE(json_group_array(json_object(\
               'number', number, 'url', url, 'state', state, 'base_branch', base_branch, \
               'head_branch', head_branch, 'stack_order', stack_order)), '[]') \
             FROM (SELECT number, url, state, base_branch, head_branch, stack_order \
                   FROM proj_pull_requests WHERE thread_id = {} ORDER BY stack_order, number)",
            sql_text_literal(&thread.thread_id)
        ))
        .await?;
    let document = rows.first().cloned().unwrap_or_else(|| "[]".to_owned());
    let stored: Vec<StoredPullRequest> =
        serde_json::from_str(&document).map_err(CoreError::from)?;
    let pull_requests = stored
        .into_iter()
        .map(|record| PullRequestRecord {
            number: record.number,
            title: String::new(),
            state: record.state,
            head_branch: record.head_branch,
            base_branch: record.base_branch,
            stack_order: record.stack_order,
            url: record.url,
        })
        .collect();
    Ok(Json(PullRequestsResponse { pull_requests }))
}

/// Request a refresh of one thread's pull request stack.
///
/// The forge is never called on the request path: a `sync_pr` outbox effect is enqueued in its own
/// committed transaction and the runtime's registered handler performs the sync, so an
/// unauthenticated or unreachable forge degrades silently instead of failing the request.
pub(crate) async fn sync_pull_requests(
    State(state): State<Arc<ServerState>>,
    UrlPath(thread_id): UrlPath<String>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    let outbox = OutboxWorker::new(state.storage.clone(), SYNC_PR_LEASE);
    // A manual request always queues fresh work; the unique key keeps it from being coalesced with
    // a turn-triggered sync that is still pending.
    let dedupe_key = format!("manual:{}:{}", thread.thread_id, uuid::Uuid::now_v7());
    let mut transaction = state
        .storage
        .write_pool()
        .begin()
        .await
        .map_err(CoreError::from)?;
    outbox
        .enqueue_in_tx(
            &mut transaction,
            SYNC_PR_EFFECT,
            Some(&dedupe_key),
            serde_json::json!({ "thread_id": thread.thread_id }),
            SYNC_PR_RETRIES,
        )
        .await?;
    transaction.commit().await.map_err(CoreError::from)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({ "accepted": true })),
    ))
}

/// Declared Quick Actions, trust warnings and pending approvals of one workspace.
///
/// `workspace_id` defaults to the project's `main` checkout. A workspace that belongs to another
/// project is refused as a validation failure, and a cleaned or archived checkout cannot offer
/// runnable actions.
pub(crate) async fn quick_actions(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<QuickActionsResponse>, ApiError> {
    let project = require_project(&state, &project_id).await?;
    let workspace = match query.get("workspace_id") {
        Some(workspace_id) if !workspace_id.trim().is_empty() => {
            let workspace = state
                .storage
                .get_workspace(workspace_id.trim())
                .await?
                .ok_or_else(|| ApiError::not_found("workspace not found"))?;
            if workspace.project_id != project_id {
                return Err(ApiError::bad_request(
                    ErrorCode::ValidationFailed,
                    "workspace does not belong to this project",
                ));
            }
            workspace
        }
        _ => state
            .storage
            .list_workspaces(&project_id)
            .await?
            .into_iter()
            .find(|workspace| workspace.kind == WorkspaceKind::Main)
            .ok_or_else(|| ApiError::not_found("main workspace not found"))?,
    };
    if workspace.status != WorkspaceStatus::Active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "quick actions require an active workspace",
        ));
    }

    // The config is read from the addressed workspace, while trust is recorded against the
    // canonical project root, so a worktree action shares the trust of its project.
    let workspace_root = PathBuf::from(&workspace.worktree_path);
    let project_root = PathBuf::from(&project.root_path);
    let config = parse_workspace_config(&workspace_config_path(&workspace_root));
    let trust = TrustStore::new(&state.trust_store_path);
    let mut groups: Vec<(String, Vec<QuickActionCommand>)> = Vec::new();
    for command in config.actions {
        match groups
            .iter_mut()
            .find(|(action_id, _)| action_id == &command.action_id)
        {
            Some((_, commands)) => commands.push(command),
            None => groups.push((command.action_id.clone(), vec![command])),
        }
    }
    let mut actions = Vec::with_capacity(groups.len());
    for (action_id, commands) in groups {
        let digest = canonical_sha256(&action_id, &commands);
        let trust_status = trust.status(&project_root, &action_id, &digest)?;
        actions.push(QuickActionSummary {
            title: action_id.clone(),
            description: commands
                .first()
                .map(|command| command.command.clone())
                .unwrap_or_default(),
            action_id,
            commands,
            trust: trust_status,
        });
    }

    let mut pending_approvals = Vec::new();
    for record in state
        .storage
        .list_pending_action_approvals(&workspace.workspace_id)
        .await?
    {
        pending_approvals.push(braid_core::storage::action_approval_to_wire(&record)?);
    }

    Ok(Json(QuickActionsResponse {
        workspace_id: workspace.workspace_id,
        actions,
        warnings: config.warnings,
        pending_approvals,
    }))
}

/// Produce a workspace's working-tree diff or a checkpoint's historical diff.
///
/// A request without `limit` returns every changed file up to [`MAX_DIFF_FILES`] in one response;
/// an explicit `limit` of at least one keeps the file-offset pagination for callers that page on
/// purpose and is clamped to the same ceiling. A response whose patches exceed
/// [`MAX_DIFF_PATCH_BYTES`] is refused instead of being serialized without bound.
pub(crate) async fn diff(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath(project_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<PaginatedDiffResponse>, ApiError> {
    limiter.check(RateLimitClass::Diff, &context)?;
    let project = require_project(&state, &project_id).await?;

    let checkpoint_id = query
        .get("checkpoint_id")
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().to_owned());
    let base_ref = query
        .get("base_ref")
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().to_owned());
    if base_ref.is_some() && checkpoint_id.is_some() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "base_ref and checkpoint_id are mutually exclusive",
        ));
    }
    let file_path = query
        .get("file_path")
        .filter(|value| !value.is_empty())
        .cloned();
    let limit = match query.get("limit") {
        None => Some(MAX_DIFF_FILES),
        Some(raw) => Some(
            raw.parse::<u32>()
                .ok()
                .filter(|limit| *limit >= 1)
                .ok_or_else(|| {
                    ApiError::bad_request(ErrorCode::ValidationFailed, "limit must be >= 1")
                })?
                .min(MAX_DIFF_FILES),
        ),
    };
    let cursor = match query.get("cursor") {
        None => 0,
        Some(raw) => raw.parse::<u64>().map_err(|_| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "cursor must be a file offset")
        })?,
    };
    // The session card only reads the whole-diff totals, so it asks for no patches; the response
    // then skips one Git invocation per page file and stays small.
    let include_patches = match query.get("include_patches").map(String::as_str) {
        None | Some("1" | "true") => true,
        Some("0" | "false") => false,
        Some(other) => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("include_patches must be true or false, got `{other}`"),
            ));
        }
    };

    let thread_id = query
        .get("thread_id")
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.trim().to_owned());
    let workspace =
        resolve_workspace(&state, &project_id, query.get("workspace_id"), &thread_id).await?;

    if let Some(checkpoint_id) = &checkpoint_id {
        let checkpoint = state
            .storage
            .get_checkpoint(checkpoint_id)
            .await?
            .ok_or_else(|| ApiError::not_found("checkpoint not found"))?;
        let checkpoint_thread = state
            .storage
            .get_thread(&checkpoint.thread_id)
            .await?
            .ok_or_else(|| ApiError::not_found("checkpoint not found"))?;
        let owner_mismatch = checkpoint_thread.workspace_id != workspace.workspace_id
            || thread_id
                .as_deref()
                .is_some_and(|thread_id| thread_id != checkpoint.thread_id);
        if owner_mismatch {
            return Err(ApiError::not_found("checkpoint not found"));
        }
    } else if workspace.status != WorkspaceStatus::Active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "a live diff requires an active workspace",
        ));
    }

    let request = DiffRequest {
        project_root: PathBuf::from(&project.root_path),
        worktree_path: Some(PathBuf::from(&workspace.worktree_path)),
        base_ref,
        checkpoint_ref: checkpoint_id,
        file_path,
        limit,
        cursor,
        include_patches,
    };
    let page = state.diff.diff(request).await.map_err(git_error)?;
    ensure_diff_patch_bound(&page)?;
    Ok(Json(page))
}

/// Refuse one diff page whose rendered patches exceed the response-size ceiling.
pub(crate) fn ensure_diff_patch_bound(page: &PaginatedDiffResponse) -> Result<(), ApiError> {
    let patch_bytes = page.patches.iter().fold(0usize, |total, patch| {
        total.saturating_add(patch.patch.len())
    });
    if patch_bytes > MAX_DIFF_PATCH_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            format!(
                "diff response exceeds {MAX_DIFF_PATCH_BYTES} bytes; request a smaller file or page"
            ),
        ));
    }
    Ok(())
}

/// Draft a commit message for a workspace's uncommitted changes.
///
/// The addressed workspace is resolved exactly like a diff request, then its whole working-tree
/// patch is offered to the thread's provider, or the first advertised provider, on a bounded
/// budget. `generate_commit_message` already degrades to deterministic local text when the model is
/// unavailable, so only a provider that cannot be reached at all fails the request.
pub(crate) async fn commit_message(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    UrlPath(project_id): UrlPath<String>,
    body: Result<Json<CommitMessageRequest>, JsonRejection>,
) -> Result<Json<CommitMessageResponse>, ApiError> {
    limiter.check(RateLimitClass::CommitMessage, &context)?;
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    let project = require_project(&state, &project_id).await?;
    let thread_id = body
        .thread_id
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let workspace =
        resolve_workspace(&state, &project_id, body.workspace_id.as_ref(), &thread_id).await?;
    if workspace.status != WorkspaceStatus::Active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "a commit message requires an active workspace",
        ));
    }

    let page = state
        .diff
        .diff(DiffRequest {
            project_root: PathBuf::from(&project.root_path),
            worktree_path: Some(PathBuf::from(&workspace.worktree_path)),
            base_ref: None,
            checkpoint_ref: None,
            file_path: None,
            limit: Some(MAX_DIFF_FILES),
            cursor: 0,
            include_patches: true,
        })
        .await
        .map_err(git_error)?;
    ensure_diff_patch_bound(&page)?;
    let diff = page
        .patches
        .iter()
        .map(|patch| patch.patch.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if diff.trim().is_empty() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "a commit message needs uncommitted changes",
        ));
    }

    let provider_id = match &thread_id {
        Some(thread_id) => {
            state
                .storage
                .get_thread(thread_id)
                .await?
                .ok_or_else(|| ApiError::not_found("thread not found"))?
                .provider
        }
        None => state
            .providers
            .summaries()
            .into_iter()
            .map(|summary| summary.provider_id)
            .next()
            .unwrap_or_else(|| "codex".to_owned()),
    };
    let provider = state.providers.get(&provider_id).ok_or_else(|| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("provider {provider_id} is not available"),
        )
    })?;
    let (message, source) = generate_commit_message(
        provider.as_ref(),
        &diff,
        state.lightweight_generation_timeout,
    )
    .await?;
    Ok(Json(CommitMessageResponse { message, source }))
}

/// List the terminal sessions a workspace still retains.
pub(crate) async fn list_pty_sessions(
    State(state): State<Arc<ServerState>>,
    UrlPath(workspace_id): UrlPath<String>,
) -> Result<Json<PtySessionsResponse>, ApiError> {
    let workspace = state
        .storage
        .get_workspace(&workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    let sessions = state
        .pty
        .list_sessions(&workspace.workspace_id)
        .await
        .sessions;
    Ok(Json(PtySessionsResponse { sessions }))
}

/// Open an interactive shell in an active workspace.
///
/// Omitted dimensions fall back to the host's default terminal size; an explicit size outside the
/// accepted range, a non-active workspace or an exhausted running-session quota keeps a distinct
/// status so a client can tell a bad request from a conflict and a resource limit.
pub(crate) async fn create_pty_session(
    State(state): State<Arc<ServerState>>,
    UrlPath(workspace_id): UrlPath<String>,
    body: Result<Json<PtyCreateRequest>, JsonRejection>,
) -> Result<Json<PtySessionInfo>, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    if !body.workspace_id.trim().is_empty() && body.workspace_id != workspace_id {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "workspace_id does not match the addressed workspace",
        ));
    }
    let workspace = state
        .storage
        .get_workspace(&workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    if workspace.status != WorkspaceStatus::Active {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "a terminal requires an active workspace",
        ));
    }
    let cols = body.cols.unwrap_or(DEFAULT_PTY_COLS);
    let rows = body.rows.unwrap_or(DEFAULT_PTY_ROWS);
    let worktree = std::path::Path::new(&workspace.worktree_path);
    // An active workspace's directory is the shell's working directory; a recorded path that no
    // longer exists is refused instead of recreated, so a deleted or unmounted checkout cannot
    // silently come back as an empty directory that looks like the project.
    if !worktree.is_dir() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "the workspace directory does not exist",
        ));
    }
    let session = state
        .pty
        .create_session(&workspace.workspace_id, worktree, cols, rows)
        .await
        .map_err(pty_error)?;
    Ok(Json(session))
}

/// Optional workspace scope supplied when closing a retained terminal session.
#[derive(serde::Deserialize, Default)]
pub(crate) struct ClosePtyQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}

/// Terminate one retained terminal session owned by a known active workspace.
///
/// An optional `workspace_id` query parameter must name that same owner; a mismatch, an unknown
/// session and an ownerless session all answer as an absent session so one workspace cannot delete
/// another workspace's terminal. Repeated failures are throttled per source address.
pub(crate) async fn close_pty_session(
    State(state): State<Arc<ServerState>>,
    UrlPath(session_id): UrlPath<String>,
    Query(query): Query<ClosePtyQuery>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Result<StatusCode, ApiError> {
    let source = crate::ws_pty::peer_ip(peer);
    if !state.pty_attach_throttle.allows(source) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many failed terminal session attempts",
        ));
    }
    let Some(owner) = crate::ws_pty::owned_workspace(&state, &session_id).await else {
        state.pty_attach_throttle.record_failure(source);
        return Err(pty_session_not_found());
    };
    let requested = query
        .workspace_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if requested.is_some_and(|workspace_id| workspace_id != owner) {
        state.pty_attach_throttle.record_failure(source);
        return Err(pty_session_not_found());
    }
    match state
        .pty
        .close_session_in_workspace(&owner, &session_id)
        .await
    {
        Ok(()) => {
            state.pty_attach_throttle.clear(source);
            Ok(StatusCode::OK)
        }
        Err(error) => {
            state.pty_attach_throttle.record_failure(source);
            Err(pty_error(error))
        }
    }
}

/// A terminal session identifier that does not resolve to an owned session.
fn pty_session_not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "terminal session not found",
    )
}

/// Resolve the workspace a diff address refers to.
async fn resolve_workspace(
    state: &ServerState,
    project_id: &str,
    workspace_id: Option<&String>,
    thread_id: &Option<String>,
) -> Result<Workspace, ApiError> {
    let workspace_id = workspace_id
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());
    let (workspace_id, thread_workspace) = match (workspace_id, thread_id) {
        (Some(workspace_id), Some(thread_id)) => {
            let thread = state
                .storage
                .get_thread(thread_id)
                .await?
                .ok_or_else(|| ApiError::not_found("thread not found"))?;
            (Some(workspace_id.to_owned()), Some(thread.workspace_id))
        }
        (Some(workspace_id), None) => (Some(workspace_id.to_owned()), None),
        (None, Some(thread_id)) => {
            let thread = state
                .storage
                .get_thread(thread_id)
                .await?
                .ok_or_else(|| ApiError::not_found("thread not found"))?;
            (Some(thread.workspace_id.clone()), None)
        }
        (None, None) => {
            let main = state
                .storage
                .list_workspaces(project_id)
                .await?
                .into_iter()
                .find(|workspace| workspace.kind == WorkspaceKind::Main)
                .ok_or_else(|| ApiError::not_found("main workspace not found"))?;
            (Some(main.workspace_id), None)
        }
    };
    let workspace_id = workspace_id.expect("every arm supplies a workspace");
    if let Some(thread_workspace) = thread_workspace
        && thread_workspace != workspace_id
    {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "thread does not belong to the requested workspace",
        ));
    }
    let workspace = state
        .storage
        .get_workspace(&workspace_id)
        .await?
        .ok_or_else(|| ApiError::not_found("workspace not found"))?;
    if workspace.project_id != project_id {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "workspace does not belong to this project",
        ));
    }
    Ok(workspace)
}

/// Load a project or report it missing.
async fn require_project(
    state: &ServerState,
    project_id: &str,
) -> Result<braid_protocol::domain::Project, ApiError> {
    state
        .storage
        .list_projects()
        .await?
        .into_iter()
        .find(|project| project.project_id == project_id)
        .ok_or_else(|| ApiError::not_found("project not found"))
}

/// Quote `value` as a SQLite string literal.
///
/// The storage read helpers take finished SQL, so a caller-supplied identifier is escaped by
/// doubling its single quotes instead of being interpolated raw.
fn sql_text_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Map a Git failure onto the HTTP status that describes it.
pub(crate) fn git_error(error: GitError) -> ApiError {
    let code = error.code();
    let status = match code {
        ErrorCode::Forbidden => StatusCode::FORBIDDEN,
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::InvalidState
        | ErrorCode::DirtyWorktree
        | ErrorCode::WorktreeConflict
        | ErrorCode::RestoreBlocked
        | ErrorCode::QuotaExceeded => StatusCode::CONFLICT,
        _ => StatusCode::BAD_REQUEST,
    };
    ApiError::new(status, code, error.message())
}

/// Map a terminal failure onto the HTTP status that describes it.
///
/// The adapter classifies missing sessions, invalid sizes, inactive workspaces and an exhausted
/// running-session quota, so the transport only translates those codes into statuses.
fn pty_error(error: PtyError) -> ApiError {
    let status = match error.code() {
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::InvalidState => StatusCode::CONFLICT,
        ErrorCode::QuotaExceeded => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::ValidationFailed => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, error.code(), error.message())
}
