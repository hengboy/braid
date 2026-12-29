//! Authenticated HTTP endpoints for the plugin marketplace, settings, panels and audit log.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use braid_plugins::PluginError;
use braid_protocol::error::ErrorCode;
use braid_protocol::plugin::{
    PluginActionResponse, PluginAuditResponse, PluginCommandInvokeRequest,
    PluginCommandInvokeResponse, PluginInstallRequest, PluginListResponse,
    PluginPanelActionRequest, PluginPanelActionResponse, PluginPanelRenderRequest,
    PluginPanelRenderResponse, PluginSettingsResponse, PluginSettingsUpdateRequest,
    PluginUpdateRequest, PluginValidateRequest, PluginValidationReport,
};
use serde::de::DeserializeOwned;

use crate::router::ApiError;
use crate::state::ServerState;

/// Map one plugin runtime failure onto the canonical HTTP error shape.
fn plugin_error(error: PluginError) -> ApiError {
    match error {
        PluginError::Validation(message) => {
            ApiError::bad_request(ErrorCode::ValidationFailed, message)
        }
        PluginError::Archive(message) => {
            ApiError::bad_request(ErrorCode::ValidationFailed, message)
        }
        PluginError::Hash(message) => ApiError::bad_request(ErrorCode::ValidationFailed, message),
        PluginError::NotFound(message) => ApiError::not_found(message),
        PluginError::InvalidState(message) => {
            ApiError::new(StatusCode::CONFLICT, ErrorCode::InvalidState, message)
        }
        PluginError::AccessGrowth(message) => ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            format!("access_growth: {message}"),
        ),
        other => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            other.to_string(),
        ),
    }
}

/// Decode an optional JSON request body, falling back to the type's default for an empty body.
fn parse_body<T: DeserializeOwned + Default>(body: &Bytes) -> Result<T, ApiError> {
    if body.is_empty() {
        return Ok(T::default());
    }
    serde_json::from_slice(body)
        .map_err(|error| ApiError::bad_request(ErrorCode::ValidationFailed, error.to_string()))
}

/// Installed plugins, marketplace catalog entries and configured catalog sources.
pub(crate) async fn list(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<PluginListResponse>, ApiError> {
    let response = state
        .plugin_service
        .list_plugins()
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Refresh the configured Git catalog snapshot and return the fresh plugin list.
pub(crate) async fn refresh(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<PluginListResponse>, ApiError> {
    state
        .plugin_service
        .refresh_catalog()
        .await
        .map_err(plugin_error)?;
    let response = state
        .plugin_service
        .list_plugins()
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Strictly validate a local plugin directory or archive without installing it.
pub(crate) async fn validate(
    State(state): State<Arc<ServerState>>,
    body: Bytes,
) -> Result<Json<PluginValidationReport>, ApiError> {
    let request: PluginValidateRequest = parse_body(&body)?;
    let report = state
        .plugin_service
        .validate_path(std::path::Path::new(&request.path))
        .await;
    Ok(Json(report))
}

/// Install and hot-activate a plugin from a catalog, local path or archive.
pub(crate) async fn install(
    State(state): State<Arc<ServerState>>,
    body: Bytes,
) -> Result<Json<PluginActionResponse>, ApiError> {
    let request: PluginInstallRequest = parse_body(&body)?;
    let response = state
        .plugin_service
        .install(request)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Hot-enable an installed plugin.
pub(crate) async fn enable(
    State(state): State<Arc<ServerState>>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<PluginActionResponse>, ApiError> {
    let response = state
        .plugin_service
        .enable(&key)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Hot-disable an installed plugin.
pub(crate) async fn disable(
    State(state): State<Arc<ServerState>>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<PluginActionResponse>, ApiError> {
    let response = state
        .plugin_service
        .disable(&key)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Hot-upgrade an installed plugin, enforcing consent on access growth.
pub(crate) async fn update(
    State(state): State<Arc<ServerState>>,
    UrlPath(key): UrlPath<String>,
    body: Bytes,
) -> Result<Json<PluginActionResponse>, ApiError> {
    let request: PluginUpdateRequest = parse_body(&body)?;
    let response = state
        .plugin_service
        .update(
            &key,
            request.approve_access_growth,
            request.expected_catalog_commit.as_deref(),
        )
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Atomically roll an installed plugin back to its retained version.
pub(crate) async fn rollback(
    State(state): State<Arc<ServerState>>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<PluginActionResponse>, ApiError> {
    let response = state
        .plugin_service
        .rollback(&key)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Hot-uninstall an installed plugin, preserving its data unless `purge_data=true`.
pub(crate) async fn uninstall(
    State(state): State<Arc<ServerState>>,
    UrlPath(key): UrlPath<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<PluginActionResponse>, ApiError> {
    let purge_data = match params.get("purge_data").map(String::as_str) {
        None => false,
        Some("true") => true,
        Some("false") => false,
        Some(other) => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("purge_data must be true or false, got `{other}`"),
            ));
        }
    };
    let response = state
        .plugin_service
        .uninstall(&key, purge_data)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Read the persisted declarative settings values of one plugin.
pub(crate) async fn get_settings(
    State(state): State<Arc<ServerState>>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<PluginSettingsResponse>, ApiError> {
    let response = state
        .plugin_service
        .get_settings(&key)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Persist declarative settings values of one plugin.
pub(crate) async fn update_settings(
    State(state): State<Arc<ServerState>>,
    UrlPath(key): UrlPath<String>,
    body: Bytes,
) -> Result<Json<PluginSettingsResponse>, ApiError> {
    let request: PluginSettingsUpdateRequest = parse_body(&body)?;
    let response = state
        .plugin_service
        .update_settings(&key, request.values)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Render one declarative plugin panel tree.
pub(crate) async fn render_panel(
    State(state): State<Arc<ServerState>>,
    UrlPath((key, panel_id)): UrlPath<(String, String)>,
    body: Bytes,
) -> Result<Json<PluginPanelRenderResponse>, ApiError> {
    let request: PluginPanelRenderRequest = parse_body(&body)?;
    let response = state
        .plugin_service
        .render_panel(&key, &panel_id, request)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Invoke one action from a rendered plugin panel.
pub(crate) async fn panel_action(
    State(state): State<Arc<ServerState>>,
    UrlPath((key, panel_id)): UrlPath<(String, String)>,
    body: Bytes,
) -> Result<Json<PluginPanelActionResponse>, ApiError> {
    let request: PluginPanelActionRequest = parse_body(&body)?;
    let response = state
        .plugin_service
        .invoke_panel_action(&key, &panel_id, request)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Invoke one contributed plugin command from any host surface.
pub(crate) async fn invoke_command(
    State(state): State<Arc<ServerState>>,
    UrlPath((key, command_id)): UrlPath<(String, String)>,
    body: Bytes,
) -> Result<Json<PluginCommandInvokeResponse>, ApiError> {
    let request: PluginCommandInvokeRequest = parse_body(&body)?;
    let response = state
        .plugin_service
        .invoke_command(&key, &command_id, request)
        .await
        .map_err(plugin_error)?;
    Ok(Json(response))
}

/// Recent plugin lifecycle and consent audit entries.
pub(crate) async fn audit(
    State(state): State<Arc<ServerState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<PluginAuditResponse>, ApiError> {
    let limit = match params.get("limit") {
        None => 50,
        Some(raw) => raw.parse::<usize>().map_err(|_| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "limit must be a non-negative integer",
            )
        })?,
    };
    let limit = limit.clamp(1, 500);
    Ok(Json(state.plugin_service.list_audit(limit)))
}
