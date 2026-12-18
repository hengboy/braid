//! Project forge listings, cached pull request pre-review, issue research and pull request merge.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use braid_core::ports::{
    ForgeIssueContextRequest, ForgeMergeRequest, ForgePullRequestContextRequest, ForgeReadRequest,
    PortError,
};
use braid_core::storage::ForgeAnalysisRecord;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    MergePullRequestResponse, PrereviewRequest, PrereviewResponse, PrereviewResult, ProjectIssues,
    ProjectPullRequests, ResearchRequest, ResearchResponse, ResearchResult,
};

use crate::forge_analysis;
use crate::router::ApiError;
use crate::state::ServerState;

/// Cache kind for pull request pre-review results.
const PREREVIEW_KIND: &str = "prereview";
/// Cache kind for issue research results.
const RESEARCH_KIND: &str = "research";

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

/// Produce or reuse the cached structured pre-review of one pull request.
pub(crate) async fn prereview(
    State(state): State<Arc<ServerState>>,
    Path((project_id, number)): Path<(String, String)>,
    body: Result<Json<PrereviewRequest>, JsonRejection>,
) -> Result<Json<PrereviewResponse>, ApiError> {
    let project = project(&state, &project_id).await?;
    let number = forge_number(&number)?;
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    if let Some(provider_id) = forge_analysis::invalid_runner_provider(&state, body.runner.as_ref())
    {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            format!("provider {provider_id} is not available"),
        ));
    }
    let context = state
        .ports
        .forge
        .pull_request_context(ForgePullRequestContextRequest {
            project_id: project_id.clone(),
            repository_root: PathBuf::from(&project.root_path),
            number,
        })
        .await
        .map_err(forge_error)?;
    let fingerprint = forge_analysis::context_fingerprint(&context);
    if let Some(record) = state
        .storage
        .get_forge_analysis(&project_id, PREREVIEW_KIND, number)
        .await?
        && record.fingerprint == fingerprint
        && let Ok(result) = serde_json::from_str::<PrereviewResult>(&record.result_json)
    {
        return Ok(Json(PrereviewResponse {
            result,
            provider_id: record.provider_id,
            created_at: record.updated_at,
        }));
    }
    let analysis = forge_analysis::prereview(&state, body.runner.as_ref(), &context).await;
    let now = braid_core::now_ms();
    state
        .storage
        .upsert_forge_analysis(&ForgeAnalysisRecord {
            project_id: project_id.clone(),
            kind: PREREVIEW_KIND.to_owned(),
            number,
            fingerprint,
            result_json: serialize_analysis(&analysis.result)?,
            provider_id: analysis.provider_id.clone(),
            created_at: now,
            updated_at: now,
        })
        .await?;
    Ok(Json(PrereviewResponse {
        result: analysis.result,
        provider_id: analysis.provider_id,
        created_at: now,
    }))
}

/// Produce or reuse the cached structured research of one issue.
pub(crate) async fn research(
    State(state): State<Arc<ServerState>>,
    Path((project_id, number)): Path<(String, String)>,
    body: Result<Json<ResearchRequest>, JsonRejection>,
) -> Result<Json<ResearchResponse>, ApiError> {
    let project = project(&state, &project_id).await?;
    let number = forge_number(&number)?;
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    if let Some(provider_id) = forge_analysis::invalid_runner_provider(&state, body.runner.as_ref())
    {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            format!("provider {provider_id} is not available"),
        ));
    }
    let context = state
        .ports
        .forge
        .issue_context(ForgeIssueContextRequest {
            project_id: project_id.clone(),
            repository_root: PathBuf::from(&project.root_path),
            number,
        })
        .await
        .map_err(forge_error)?;
    let fingerprint = forge_analysis::context_fingerprint(&context);
    if let Some(record) = state
        .storage
        .get_forge_analysis(&project_id, RESEARCH_KIND, number)
        .await?
        && record.fingerprint == fingerprint
        && let Ok(result) = serde_json::from_str::<ResearchResult>(&record.result_json)
    {
        return Ok(Json(ResearchResponse {
            result,
            provider_id: record.provider_id,
            created_at: record.updated_at,
        }));
    }
    let analysis = forge_analysis::research(&state, body.runner.as_ref(), &context).await;
    let now = braid_core::now_ms();
    state
        .storage
        .upsert_forge_analysis(&ForgeAnalysisRecord {
            project_id: project_id.clone(),
            kind: RESEARCH_KIND.to_owned(),
            number,
            fingerprint,
            result_json: serialize_analysis(&analysis.result)?,
            provider_id: analysis.provider_id.clone(),
            created_at: now,
            updated_at: now,
        })
        .await?;
    Ok(Json(ResearchResponse {
        result: analysis.result,
        provider_id: analysis.provider_id,
        created_at: now,
    }))
}

/// Merge one pull request through the forge, classifying missing and conflicting merges.
pub(crate) async fn merge_pull_request(
    State(state): State<Arc<ServerState>>,
    Path((project_id, number)): Path<(String, String)>,
) -> Result<Json<MergePullRequestResponse>, ApiError> {
    let project = project(&state, &project_id).await?;
    let number = forge_number(&number)?;
    state
        .ports
        .forge
        .merge_pull_request(ForgeMergeRequest {
            project_id,
            repository_root: PathBuf::from(project.root_path),
            number,
        })
        .await
        .map_err(forge_error)?;
    Ok(Json(MergePullRequestResponse { merged: true }))
}

fn serialize_analysis<T: serde::Serialize>(result: &T) -> Result<String, ApiError> {
    serde_json::to_string(result).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("analysis result could not be serialized: {error}"),
        )
    })
}

fn forge_number(raw: &str) -> Result<i64, ApiError> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|number| *number > 0)
        .ok_or_else(|| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "forge number must be a positive integer",
            )
        })
}

fn forge_error(error: PortError) -> ApiError {
    let status = match error.code {
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::InvalidState | ErrorCode::Conflict => StatusCode::CONFLICT,
        ErrorCode::ValidationFailed => StatusCode::BAD_REQUEST,
        ErrorCode::Forbidden => StatusCode::FORBIDDEN,
        ErrorCode::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::Unsupported => StatusCode::NOT_IMPLEMENTED,
        _ => StatusCode::BAD_GATEWAY,
    };
    ApiError::new(status, error.code, error.message)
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
