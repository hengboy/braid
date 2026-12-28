//! REST control plane at `/api/browser/*`.
//!
//! Every route sits inside the shared authenticated `/api` subtree, inheriting the same Bearer
//! token / session cookie, Origin and CSRF rules as the rest of the host. All business state and
//! policy enforcement stay in [`BrowserService`] through the shared [`BrowserGateway`].

use std::collections::HashMap;
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use braid_browser::{BrowserError, SnapshotRequest};
use braid_core::error::CoreError;
use braid_protocol::browser::{
    AllowLocalServerRequest, BrowserActRequest, BrowserAppearanceRequest,
    BrowserApprovalRespondRequest, BrowserApprovalResponse, BrowserApprovalsResponse,
    BrowserAuditResponse as AuditResponse, BrowserCapabilitiesResponse, BrowserClearCookiesRequest,
    BrowserCookieImportRequest, BrowserCookieImportResponse, BrowserDownloadResponse,
    BrowserDownloadsResponse, BrowserExtensionEntry, BrowserExtensionsResponse, BrowserFindRequest,
    BrowserFindResponse, BrowserGrabHoverRequest, BrowserGrabHoverResponse, BrowserGrabRequest,
    BrowserGrabResponse, BrowserHandoffCancelRequest, BrowserHandoffCompleteRequest,
    BrowserHandoffExtendRequest, BrowserHandoffResponse, BrowserHistoryResponse,
    BrowserIdentityRequest, BrowserLocalServersResponse, BrowserMuteRequest,
    BrowserNavigateResponse, BrowserNetworkResponse, BrowserPasswordSummary,
    BrowserPasswordsResponse, BrowserPrepareRuntimeRequest, BrowserPromptRespondRequest,
    BrowserPromptsResponse, BrowserRuntimeStatusResponse, BrowserScreenshotRequest,
    BrowserScreenshotResponse, BrowserSessionResponse, BrowserSessionsResponse,
    BrowserSnapshotRequest, BrowserSnapshotResponse, BrowserSpaceResponse, BrowserSpacesResponse,
    BrowserSubagentDetailResponse, BrowserSubagentMessageRequest, BrowserSubagentRunResponse,
    BrowserSubagentRunsResponse, BrowserTakeoverRequest, BrowserUploadStageRequest,
    BrowserUploadSubmitRequest, BrowserUploadSubmitResponse, BrowserUploadsResponse,
    BrowserViewportRequest, BrowserVisitEntry, BrowserVisitsResponse, BrowserZoomRequest,
    BrowserZoomResponse, ClearBrowserVisitsRequest, CreateBrowserSpaceRequest,
    LoadBrowserExtensionRequest, NavigateBrowserRequest, OpenBrowserSessionRequest,
    ReloadBrowserRequest, RestoreBrowserVisitsRequest, RevealBrowserPasswordResponse,
    SaveBrowserPasswordRequest, StartBrowserSubagentRequest, ToggleBrowserExtensionRequest,
    TrustLocalCertificateRequest, UpdateBrowserPolicyRequest,
};
use braid_protocol::error::ErrorCode;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::mcp::{BrowserGateway, ScopedTokenBinding};
use crate::router::ApiError;
use crate::state::ServerState;

/// Default number of downloads and audit actions returned when no limit is named.
const DEFAULT_LIST_LIMIT: i64 = 50;

impl From<BrowserError> for ApiError {
    fn from(error: BrowserError) -> Self {
        let message = error.to_string();
        match error {
            BrowserError::NotFound(_) => {
                ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, message)
            }
            BrowserError::InvalidRequest(_) => ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::ValidationFailed,
                message,
            ),
            BrowserError::PolicyDenied(_) => {
                ApiError::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
            }
            BrowserError::HumanHandoffRequired(_) => {
                ApiError::new(StatusCode::CONFLICT, ErrorCode::AuthRequired, message)
            }
            BrowserError::ApprovalRequired(_) => {
                ApiError::new(StatusCode::CONFLICT, ErrorCode::InvalidState, message)
            }
            BrowserError::ControlRevoked | BrowserError::LeaseExpired => {
                ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
            }
            BrowserError::StaleSnapshot
            | BrowserError::SessionClosed
            | BrowserError::UploadClearedOnCrossDomain => {
                ApiError::new(StatusCode::CONFLICT, ErrorCode::Conflict, message)
            }
            BrowserError::ResourceLimitExceeded(_) => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::QuotaExceeded,
                message,
            ),
            BrowserError::BrowserNotInstalled => ApiError::new(
                StatusCode::PRECONDITION_FAILED,
                ErrorCode::ProviderNotInstalled,
                message,
            ),
            BrowserError::Unsupported(_) => {
                ApiError::new(StatusCode::NOT_IMPLEMENTED, ErrorCode::Unsupported, message)
            }
            BrowserError::Storage(CoreError::NotFound) => {
                ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, message)
            }
            BrowserError::Storage(CoreError::InvalidInput(_)) => ApiError::new(
                StatusCode::BAD_REQUEST,
                ErrorCode::ValidationFailed,
                message,
            ),
            BrowserError::Storage(CoreError::InvalidState(_)) => {
                ApiError::new(StatusCode::CONFLICT, ErrorCode::InvalidState, message)
            }
            BrowserError::Storage(CoreError::RateLimited(_)) => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                message,
            ),
            other => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                other.to_string(),
            ),
        }
    }
}

fn limit_param(params: &HashMap<String, String>, key: &str) -> Result<Option<i64>, ApiError> {
    match params.get(key) {
        None => Ok(None),
        Some(raw) => raw
            .trim()
            .parse::<i64>()
            .map(|value| Some(value.clamp(1, 200)))
            .map_err(|_| {
                ApiError::bad_request(
                    ErrorCode::ValidationFailed,
                    format!("{key} must be an integer"),
                )
            }),
    }
}

fn default_limit(params: &HashMap<String, String>) -> Result<i64, ApiError> {
    Ok(limit_param(params, "limit")?.unwrap_or(DEFAULT_LIST_LIMIT))
}

pub(crate) async fn capabilities(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
) -> Json<BrowserCapabilitiesResponse> {
    Json(gateway.service().capabilities_response().await)
}

pub(crate) async fn runtime_status(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
) -> Result<Json<BrowserRuntimeStatusResponse>, ApiError> {
    Ok(Json(gateway.service().runtime_status().await?))
}

pub(crate) async fn prepare_runtime(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    body: Result<Json<BrowserPrepareRuntimeRequest>, JsonRejection>,
) -> Result<Json<BrowserRuntimeStatusResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(gateway.service().prepare_runtime(&request).await?))
}

pub(crate) async fn list_spaces(
    State(_state): State<Arc<ServerState>>,
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<BrowserSpacesResponse>, ApiError> {
    let project_id = params
        .get("project_id")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    Ok(Json(gateway.service().list_spaces(project_id).await?))
}

pub(crate) async fn create_space(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    body: Result<Json<CreateBrowserSpaceRequest>, JsonRejection>,
) -> Result<Json<BrowserSpaceResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(gateway.service().create_space(&request).await?))
}

/// Ensure the default project-isolated Space exists for one project.
pub(crate) async fn ensure_space(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    body: Result<Json<CreateBrowserSpaceRequest>, JsonRejection>,
) -> Result<Json<BrowserSpaceResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    let project_id = request.project_id.ok_or_else(|| {
        ApiError::from(BrowserError::InvalidRequest(
            "ensure_space requires `project_id`".to_owned(),
        ))
    })?;
    let space = gateway
        .service()
        .ensure_project_space(&project_id, Some(&request.name))
        .await?;
    Ok(Json(BrowserSpaceResponse { space }))
}

pub(crate) async fn get_space(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
) -> Result<Json<BrowserSpaceResponse>, ApiError> {
    let space = gateway.service().get_space(&space_id).await?;
    Ok(Json(BrowserSpaceResponse { space }))
}

pub(crate) async fn update_policy(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Result<Json<UpdateBrowserPolicyRequest>, JsonRejection>,
) -> Result<Json<BrowserSpaceResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway.service().update_policy(&space_id, &request).await?,
    ))
}

pub(crate) async fn delete_space(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    gateway.service().delete_space(&space_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn update_identity(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Result<Json<BrowserIdentityRequest>, JsonRejection>,
) -> Result<Json<BrowserSpaceResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .update_space_identity(&space_id, &request)
            .await?,
    ))
}

pub(crate) async fn import_cookies(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Result<Json<BrowserCookieImportRequest>, JsonRejection>,
) -> Result<Json<BrowserCookieImportResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .import_cookies(&space_id, &request)
            .await?,
    ))
}

pub(crate) async fn clear_cookies(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let request: BrowserClearCookiesRequest = if body.is_empty() {
        BrowserClearCookiesRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "invalid clear cookies body")
        })?
    };
    gateway.service().clear_cookies(&space_id, &request).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn list_extensions(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
) -> Result<Json<BrowserExtensionsResponse>, ApiError> {
    Ok(Json(gateway.service().list_extensions(&space_id).await?))
}

pub(crate) async fn load_extension(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Result<Json<LoadBrowserExtensionRequest>, JsonRejection>,
) -> Result<Json<BrowserExtensionEntry>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .load_extension(&space_id, &request)
            .await?,
    ))
}

pub(crate) async fn toggle_extension(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path((space_id, extension_id)): Path<(String, String)>,
    body: Result<Json<ToggleBrowserExtensionRequest>, JsonRejection>,
) -> Result<Json<BrowserExtensionEntry>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .toggle_extension(&space_id, &extension_id, &request)
            .await?,
    ))
}

pub(crate) async fn remove_extension(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path((space_id, extension_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    gateway
        .service()
        .remove_extension(&space_id, &extension_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn list_passwords(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
) -> Result<Json<BrowserPasswordsResponse>, ApiError> {
    Ok(Json(gateway.service().list_passwords(&space_id).await?))
}

pub(crate) async fn save_password(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Result<Json<SaveBrowserPasswordRequest>, JsonRejection>,
) -> Result<Json<BrowserPasswordSummary>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway.service().save_password(&space_id, &request).await?,
    ))
}

pub(crate) async fn reveal_password(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path((space_id, entry_id)): Path<(String, String)>,
) -> Result<Json<RevealBrowserPasswordResponse>, ApiError> {
    Ok(Json(
        gateway
            .service()
            .reveal_password(&space_id, &entry_id)
            .await?,
    ))
}

pub(crate) async fn delete_password(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path((space_id, entry_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    gateway
        .service()
        .delete_password(&space_id, &entry_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn list_local_servers(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
) -> Result<Json<BrowserLocalServersResponse>, ApiError> {
    Ok(Json(gateway.service().list_local_servers(&space_id).await?))
}

pub(crate) async fn allow_local_server(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Result<Json<AllowLocalServerRequest>, JsonRejection>,
) -> Result<Json<BrowserSpaceResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .allow_local_server(&space_id, &request)
            .await?,
    ))
}

pub(crate) async fn list_sessions(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<BrowserSessionsResponse>, ApiError> {
    let space_id = params
        .get("space_id")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    let sessions = gateway.service().list_sessions(space_id).await?;
    Ok(Json(BrowserSessionsResponse { sessions }))
}

pub(crate) async fn list_prompts(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserPromptsResponse>, ApiError> {
    Ok(Json(gateway.service().list_prompts(&session_id).await?))
}

pub(crate) async fn respond_prompt(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path((session_id, prompt_id)): Path<(String, String)>,
    body: Result<Json<BrowserPromptRespondRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    gateway
        .service()
        .respond_prompt(&session_id, &prompt_id, &request)
        .await?;
    Ok(Json(json!({
        "prompt_id": prompt_id,
        "session_id": session_id,
        "resolved": true,
    })))
}

pub(crate) async fn restore_session(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserSessionResponse>, ApiError> {
    let session = gateway.service().restore_session(&session_id).await?;
    Ok(Json(BrowserSessionResponse { session }))
}

pub(crate) async fn sweep_memory_saver(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    gateway.service().get_space(&space_id).await?;
    let discarded = gateway
        .service()
        .discard_idle_sessions_in_space(Some(&space_id), braid_core::now_ms())
        .await?;
    Ok(Json(json!({
        "discarded_session_ids": discarded,
        "discarded": discarded,
    })))
}

pub(crate) async fn open_session(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    body: Result<Json<OpenBrowserSessionRequest>, JsonRejection>,
) -> Result<Json<BrowserSessionResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    let session = gateway.service().open_session(&request).await?;
    Ok(Json(BrowserSessionResponse { session }))
}

pub(crate) async fn close_session(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    gateway.service().close_session(&session_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn navigate(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<NavigateBrowserRequest>, JsonRejection>,
) -> Result<Json<BrowserNavigateResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway.service().navigate(&session_id, &request).await?,
    ))
}

pub(crate) async fn trust_local_certificate(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<TrustLocalCertificateRequest>, JsonRejection>,
) -> Result<Json<BrowserNavigateResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .trust_local_certificate(&session_id, &request.challenge_id)
            .await?,
    ))
}

pub(crate) async fn back(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserNavigateResponse>, ApiError> {
    Ok(Json(gateway.service().go_back(&session_id).await?))
}

pub(crate) async fn forward(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserNavigateResponse>, ApiError> {
    Ok(Json(gateway.service().go_forward(&session_id).await?))
}

pub(crate) async fn reload(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Bytes,
) -> Result<Json<BrowserNavigateResponse>, ApiError> {
    let request: ReloadBrowserRequest = if body.is_empty() {
        ReloadBrowserRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "invalid reload body")
        })?
    };
    Ok(Json(
        gateway
            .service()
            .reload_with_options(&session_id, request.ignore_cache)
            .await?,
    ))
}

pub(crate) async fn mute(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserMuteRequest>, JsonRejection>,
) -> Result<Json<BrowserSessionResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    let session = gateway
        .service()
        .set_muted(&session_id, request.muted)
        .await?;
    Ok(Json(BrowserSessionResponse { session }))
}

pub(crate) async fn list_visits(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<BrowserVisitsResponse>, ApiError> {
    let query = params
        .get("q")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty());
    let limit = default_limit(&params)?;
    Ok(Json(
        gateway
            .service()
            .list_visits(&space_id, query, limit)
            .await?,
    ))
}

pub(crate) async fn delete_visit(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path((space_id, visit_id)): Path<(String, String)>,
) -> Result<Json<BrowserVisitEntry>, ApiError> {
    Ok(Json(
        gateway.service().delete_visit(&space_id, &visit_id).await?,
    ))
}

pub(crate) async fn clear_visits(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Bytes,
) -> Result<Json<BrowserVisitsResponse>, ApiError> {
    let request: ClearBrowserVisitsRequest = if body.is_empty() {
        ClearBrowserVisitsRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "invalid clear visits body")
        })?
    };
    Ok(Json(
        gateway
            .service()
            .clear_visits(&space_id, request.since_ms)
            .await?,
    ))
}

pub(crate) async fn restore_visits(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(space_id): Path<String>,
    body: Result<Json<RestoreBrowserVisitsRequest>, JsonRejection>,
) -> Result<Json<BrowserVisitsResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .restore_visits(&space_id, &request.visits)
            .await?,
    ))
}

pub(crate) async fn stop(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    gateway.service().stop_loading(&session_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn find_in_page(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserFindRequest>, JsonRejection>,
) -> Result<Json<BrowserFindResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .find_in_page(&session_id, &request)
            .await?,
    ))
}

pub(crate) async fn set_zoom(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserZoomRequest>, JsonRejection>,
) -> Result<Json<BrowserZoomResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway.service().set_zoom(&session_id, &request).await?,
    ))
}

pub(crate) async fn set_viewport(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserViewportRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    gateway
        .service()
        .set_viewport(&session_id, &request)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn set_appearance(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserAppearanceRequest>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    gateway
        .service()
        .set_appearance(&session_id, request.mode)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn history_state(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserHistoryResponse>, ApiError> {
    Ok(Json(gateway.service().history_state(&session_id).await?))
}

pub(crate) async fn snapshot(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserSnapshotRequest>, JsonRejection>,
) -> Result<Json<BrowserSnapshotResponse>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => BrowserSnapshotRequest::default(),
    };
    let response = gateway
        .service()
        .snapshot(
            &session_id,
            &SnapshotRequest {
                include_diff: request.include_diff,
                include_screenshot: false,
                max_nodes: request.max_nodes,
            },
        )
        .await?;
    Ok(Json(response))
}

pub(crate) async fn act(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserActRequest>, JsonRejection>,
) -> Result<Json<braid_protocol::browser::BrowserActResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(gateway.service().act(&session_id, &request).await?))
}

pub(crate) async fn screenshot(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserScreenshotRequest>, JsonRejection>,
) -> Result<Json<BrowserScreenshotResponse>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => BrowserScreenshotRequest::default(),
    };
    Ok(Json(
        gateway.service().screenshot(&session_id, &request).await?,
    ))
}

pub(crate) async fn grab_hover(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserGrabHoverRequest>, JsonRejection>,
) -> Result<Json<BrowserGrabHoverResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway.service().grab_hover(&session_id, &request).await?,
    ))
}

pub(crate) async fn grab_element(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserGrabRequest>, JsonRejection>,
) -> Result<Json<BrowserGrabResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .grab_element(&session_id, &request)
            .await?,
    ))
}

pub(crate) async fn clear_console(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    gateway.service().clear_console(&session_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn screenshot_blob(
    State(state): State<Arc<ServerState>>,
    Path(sha256): Path<String>,
) -> Response {
    match state.blobs.get(&sha256).await {
        Ok(bytes) => {
            let mut response = (StatusCode::OK, bytes).into_response();
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=3600"),
            );
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            response
        }
        Err(CoreError::InvalidHash) => {
            ApiError::bad_request(ErrorCode::BlobInvalidHash, "invalid screenshot hash")
                .into_response()
        }
        Err(CoreError::NotFound) => ApiError::not_found("screenshot not found").into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

pub(crate) async fn network(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserNetworkResponse>, ApiError> {
    Ok(Json(
        gateway
            .service()
            .network_checked(&session_id, "human")
            .await?,
    ))
}

pub(crate) async fn lease(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<braid_protocol::browser::BrowserLeaseResponse>, ApiError> {
    Ok(Json(gateway.service().lease_status(&session_id).await?))
}

pub(crate) async fn takeover(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserTakeoverRequest>, JsonRejection>,
) -> Result<Json<braid_protocol::browser::BrowserLeaseResponse>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => BrowserTakeoverRequest::default(),
    };
    Ok(Json(
        gateway.service().takeover(&session_id, &request).await?,
    ))
}

pub(crate) async fn release_control(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<braid_protocol::browser::BrowserReleaseControlRequest>, JsonRejection>,
) -> Result<Json<braid_protocol::browser::BrowserLeaseResponse>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => braid_protocol::browser::BrowserReleaseControlRequest::default(),
    };
    Ok(Json(
        gateway
            .service()
            .release_control(&session_id, &request)
            .await?,
    ))
}

pub(crate) async fn handoff(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserHandoffResponse>, ApiError> {
    Ok(Json(gateway.service().current_handoff(&session_id).await?))
}

pub(crate) async fn handoff_complete(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserHandoffCompleteRequest>, JsonRejection>,
) -> Result<Json<BrowserHandoffResponse>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => BrowserHandoffCompleteRequest::default(),
    };
    Ok(Json(
        gateway
            .service()
            .complete_handoff(&session_id, &request)
            .await?,
    ))
}

pub(crate) async fn handoff_cancel(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserHandoffCancelRequest>, JsonRejection>,
) -> Result<Json<BrowserHandoffResponse>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => BrowserHandoffCancelRequest::default(),
    };
    Ok(Json(
        gateway
            .service()
            .cancel_handoff(&session_id, &request)
            .await?,
    ))
}

pub(crate) async fn handoff_extend(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserHandoffExtendRequest>, JsonRejection>,
) -> Result<Json<BrowserHandoffResponse>, ApiError> {
    let request = match body {
        Ok(Json(request)) => request,
        Err(_) => BrowserHandoffExtendRequest::default(),
    };
    Ok(Json(
        gateway
            .service()
            .extend_handoff(&session_id, &request)
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OpenNativeWindowRequest {
    main_window_bounds: Option<WindowBoundsRequest>,
    bounds: Option<WindowBoundsRequest>,
}

#[derive(Debug, Deserialize)]
struct WindowBoundsRequest {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn coordinate(value: f64) -> Option<i32> {
    value
        .is_finite()
        .then(|| value.round())
        .and_then(|value| i32::try_from(value as i64).ok())
}

fn dimension(value: f64) -> Option<u32> {
    value
        .is_finite()
        .then(|| value.round().max(1.0))
        .and_then(|value| u32::try_from(value as u64).ok())
}

fn bounds_from_numbers(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Option<braid_browser::engine::NativeWindowBounds> {
    Some(braid_browser::engine::NativeWindowBounds {
        x: coordinate(x)?,
        y: coordinate(y)?,
        width: dimension(width)?,
        height: dimension(height)?,
    })
}

/// Parse `{ x, y, width, height }` into the engine's native window rectangle.
pub(crate) fn parse_window_bounds(
    value: &Value,
) -> Option<braid_browser::engine::NativeWindowBounds> {
    bounds_from_numbers(
        value.get("x")?.as_f64()?,
        value.get("y")?.as_f64()?,
        value.get("width")?.as_f64()?,
        value.get("height")?.as_f64()?,
    )
}

pub(crate) async fn open_native_window(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let request: OpenNativeWindowRequest = if body.is_empty() {
        OpenNativeWindowRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "invalid open-native-window body",
            )
        })?
    };
    let bounds = request
        .main_window_bounds
        .or(request.bounds)
        .and_then(|bounds| bounds_from_numbers(bounds.x, bounds.y, bounds.width, bounds.height));
    gateway
        .service()
        .open_native_window(&session_id, bounds)
        .await?;
    Ok(Json(json!({ "ok": true })))
}

pub(crate) async fn approvals(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
) -> Result<Json<BrowserApprovalsResponse>, ApiError> {
    Ok(Json(gateway.service().approvals().await?))
}

pub(crate) async fn respond_approval(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(approval_id): Path<String>,
    body: Result<Json<BrowserApprovalRespondRequest>, JsonRejection>,
) -> Result<Json<BrowserApprovalResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .respond_approval(&approval_id, &request)
            .await?,
    ))
}

pub(crate) async fn stage_upload(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserUploadStageRequest>, JsonRejection>,
) -> Result<Json<BrowserUploadsResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .stage_upload(&session_id, &request)
            .await?,
    ))
}

pub(crate) async fn list_uploads(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
) -> Result<Json<BrowserUploadsResponse>, ApiError> {
    Ok(Json(gateway.service().list_uploads(&session_id)?))
}

pub(crate) async fn submit_upload(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    body: Result<Json<BrowserUploadSubmitRequest>, JsonRejection>,
) -> Result<Json<BrowserUploadSubmitResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    Ok(Json(
        gateway
            .service()
            .submit_upload(&session_id, &request)
            .await?,
    ))
}

pub(crate) async fn downloads(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<BrowserDownloadsResponse>, ApiError> {
    let limit = default_limit(&params)?;
    Ok(Json(
        gateway.service().list_downloads(&session_id, limit).await?,
    ))
}

pub(crate) async fn download(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(download_id): Path<String>,
) -> Result<Json<BrowserDownloadResponse>, ApiError> {
    Ok(Json(gateway.service().get_download(&download_id).await?))
}

pub(crate) async fn cancel_download(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path((session_id, download_id)): Path<(String, String)>,
) -> Result<Json<BrowserDownloadResponse>, ApiError> {
    Ok(Json(
        gateway
            .service()
            .cancel_download(&session_id, &download_id)
            .await?,
    ))
}

pub(crate) async fn audit(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<AuditResponse>, ApiError> {
    gateway.service().get_session(&session_id).await?;
    let limit = default_limit(&params)?;
    Ok(Json(
        gateway.service().audit_actions(&session_id, limit).await?,
    ))
}

pub(crate) async fn list_subagents(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<BrowserSubagentRunsResponse>, ApiError> {
    let project_id = params
        .get("project_id")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    let session_id = params
        .get("session_id")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    let thread_id = params
        .get("thread_id")
        .map(String::as_str)
        .filter(|value| !value.is_empty());
    Ok(Json(
        gateway
            .service()
            .list_subagents(project_id, session_id, thread_id)
            .await?,
    ))
}

pub(crate) async fn start_subagent(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    body: Result<Json<StartBrowserSubagentRequest>, JsonRejection>,
) -> Result<Json<BrowserSubagentRunResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    let run = gateway.service().start_subagent(&request, "human").await?;
    Ok(Json(BrowserSubagentRunResponse { run }))
}

pub(crate) async fn get_subagent(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(run_id): Path<String>,
) -> Result<Json<BrowserSubagentDetailResponse>, ApiError> {
    Ok(Json(gateway.service().get_subagent(&run_id).await?))
}

pub(crate) async fn message_subagent(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(run_id): Path<String>,
    body: Result<Json<BrowserSubagentMessageRequest>, JsonRejection>,
) -> Result<Json<BrowserSubagentRunResponse>, ApiError> {
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    let run = gateway
        .service()
        .message_subagent(&run_id, &request, "human")
        .await?;
    Ok(Json(BrowserSubagentRunResponse { run }))
}

pub(crate) async fn stop_subagent(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(run_id): Path<String>,
) -> Result<Json<BrowserSubagentRunResponse>, ApiError> {
    let run = gateway.service().stop_subagent(&run_id).await?;
    Ok(Json(BrowserSubagentRunResponse { run }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MintBrowserTokenRequest {
    actor: Option<String>,
    provider: Option<String>,
    project_id: Option<String>,
    thread_id: Option<String>,
    space_id: Option<String>,
    session_ids: Option<Vec<String>>,
    role: Option<String>,
    ttl_ms: Option<i64>,
}

pub(crate) async fn mint_token(
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let request: MintBrowserTokenRequest = if body.is_empty() {
        MintBrowserTokenRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "invalid token mint body")
        })?
    };
    let role = request.role.unwrap_or_else(|| "controller".to_owned());
    if !matches!(
        role.as_str(),
        "controller" | "readonly" | "browser_subagent"
    ) {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "role must be controller, readonly or browser_subagent",
        ));
    }
    let session_ids = request.session_ids.unwrap_or_default();
    if role == "browser_subagent" && (session_ids.len() != 1 || session_ids[0].trim().is_empty()) {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "browser_subagent tokens require exactly one session_id",
        ));
    }
    let binding = ScopedTokenBinding {
        actor: request.actor.unwrap_or_else(|| "agent".to_owned()),
        provider: request.provider,
        project_id: request.project_id,
        thread_id: request.thread_id,
        turn_id: None,
        space_id: request.space_id,
        session_ids,
        role,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        ttl_ms: request.ttl_ms.unwrap_or(600_000),
    };
    let (token, record) = gateway.mint_token(binding);
    Ok(Json(json!({
        "token": token,
        "token_id": record.token_id,
        "actor": record.actor,
        "provider": record.provider,
        "project_id": record.project_id,
        "thread_id": record.thread_id,
        "space_id": record.space_id,
        "session_ids": record.session_ids,
        "role": record.role,
        "expires_at": record.expires_at,
    })))
}
