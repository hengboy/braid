//! Generic persisted thread artifact HTTP endpoints.
//!
//! Thread artifacts belong to the generic thread/session model and are independent of Agent Team.
//! Reads list persisted rows, upserts merge by explicit id or path, PATCH toggles the pinned flag
//! and DELETE removes one row.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    ErrorBody, SetThreadArtifactPinnedRequest, ThreadArtifactContentResponse,
    ThreadArtifactsResponse, UpsertThreadArtifactRequest,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, ThreadArtifactDeleteParams,
    ThreadArtifactDeleteResult, ThreadArtifactSetPinnedParams, ThreadArtifactSetPinnedResult,
    ThreadArtifactUpsertParams, ThreadArtifactUpsertResult,
};
use serde_json::Value;

use crate::router::ApiError;
use crate::state::ServerState;

/// List the persisted artifacts of one generic thread, oldest first.
pub(crate) async fn list(
    State(state): State<Arc<ServerState>>,
    UrlPath(thread_id): UrlPath<String>,
) -> Result<Json<ThreadArtifactsResponse>, ApiError> {
    if state.storage.get_thread(&thread_id).await?.is_none() {
        return Err(ApiError::not_found("thread not found"));
    }
    let artifacts = state.storage.list_thread_artifacts(&thread_id).await?;
    Ok(Json(ThreadArtifactsResponse { artifacts }))
}

/// Read one persisted artifact together with its file content.
///
/// Only a relative path inside the thread's workspace or an absolute path inside the host-managed
/// Agent Team plan directory is readable; any other path is refused by the core reader.
pub(crate) async fn content(
    State(state): State<Arc<ServerState>>,
    UrlPath((thread_id, artifact_id)): UrlPath<(String, String)>,
) -> Result<Json<ThreadArtifactContentResponse>, ApiError> {
    let thread = state
        .storage
        .get_thread(&thread_id)
        .await?
        .ok_or_else(|| ApiError::not_found("thread not found"))?;
    let artifact = state
        .storage
        .get_thread_artifact(&artifact_id)
        .await?
        .filter(|artifact| artifact.thread_id == thread_id)
        .ok_or_else(|| ApiError::not_found("artifact not found"))?;
    let workspace = state.storage.get_workspace(&thread.workspace_id).await?;
    let root: Option<PathBuf> = match &workspace {
        Some(workspace) if !workspace.worktree_path.trim().is_empty() => {
            Some(PathBuf::from(&workspace.worktree_path))
        }
        _ => {
            let project_id = workspace
                .as_ref()
                .map(|workspace| workspace.project_id.as_str())
                .unwrap_or(thread.project_id.as_str());
            state
                .storage
                .get_project(project_id)
                .await?
                .map(|project| PathBuf::from(project.root_path))
        }
    };
    let data_dir = state.data_dir.clone();
    let artifact_path = artifact.path.clone();
    let content = tokio::task::spawn_blocking(move || {
        braid_core::storage::artifacts::read_artifact_content(
            &data_dir,
            root.as_deref(),
            &artifact_path,
            2 * 1024 * 1024,
        )
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "artifact content could not be read",
        )
    })?
    .map_err(|error| match error {
        braid_core::error::CoreError::NotFound => ApiError::not_found("artifact file not found"),
        other => ApiError::from(other),
    })?;
    Ok(Json(ThreadArtifactContentResponse { artifact, content }))
}

/// Create or update one persisted artifact of a generic thread.
pub(crate) async fn upsert(
    State(state): State<Arc<ServerState>>,
    UrlPath(thread_id): UrlPath<String>,
    Json(request): Json<UpsertThreadArtifactRequest>,
) -> Result<Json<braid_protocol::agent_team::ThreadArtifact>, ApiError> {
    let data = submit_artifact_command(
        &state,
        Command::ThreadArtifactUpsert(ThreadArtifactUpsertParams {
            thread_id,
            artifact_id: None,
            path: request.path,
            title: request.title,
            kind: request.kind,
            source: request.source,
            source_worker_id: request.source_worker_id,
            pinned: request.pinned,
        }),
    )
    .await?;
    let result: ThreadArtifactUpsertResult = decode_result(data)?;
    Ok(Json(result.artifact))
}

/// Change the pinned flag of one persisted thread artifact.
pub(crate) async fn set_pinned(
    State(state): State<Arc<ServerState>>,
    UrlPath((thread_id, artifact_id)): UrlPath<(String, String)>,
    Json(request): Json<SetThreadArtifactPinnedRequest>,
) -> Result<Json<braid_protocol::agent_team::ThreadArtifact>, ApiError> {
    let data = submit_artifact_command(
        &state,
        Command::ThreadArtifactSetPinned(ThreadArtifactSetPinnedParams {
            thread_id,
            artifact_id,
            pinned: request.pinned,
        }),
    )
    .await?;
    let result: ThreadArtifactSetPinnedResult = decode_result(data)?;
    Ok(Json(result.artifact))
}

/// Delete one persisted thread artifact.
pub(crate) async fn delete(
    State(state): State<Arc<ServerState>>,
    UrlPath((thread_id, artifact_id)): UrlPath<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let data = submit_artifact_command(
        &state,
        Command::ThreadArtifactDelete(ThreadArtifactDeleteParams {
            thread_id,
            artifact_id,
        }),
    )
    .await?;
    let _: ThreadArtifactDeleteResult = decode_result(data)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn submit_artifact_command(state: &ServerState, command: Command) -> Result<Value, ApiError> {
    let response = state
        .runtime
        .submit(CommandEnvelope {
            command_id: uuid::Uuid::now_v7().to_string(),
            command,
        })
        .await?;
    match response.status {
        CommandStatus::Accepted | CommandStatus::AlreadyAccepted => Ok(response.data),
        _ => Err(match response.error {
            Some(error) => api_error_from_body(error),
            None => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                "thread artifact command was rejected",
            ),
        }),
    }
}

fn decode_result<T: serde::de::DeserializeOwned>(data: Value) -> Result<T, ApiError> {
    serde_json::from_value(data).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("invalid thread artifact response: {error}"),
        )
    })
}

fn api_error_from_body(body: ErrorBody) -> ApiError {
    let status = match body.code {
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::ValidationFailed | ErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
        ErrorCode::Conflict | ErrorCode::InvalidState => StatusCode::CONFLICT,
        ErrorCode::Forbidden => StatusCode::FORBIDDEN,
        ErrorCode::Unauthenticated => StatusCode::UNAUTHORIZED,
        ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    ApiError::new(status, body.code, body.message)
}
