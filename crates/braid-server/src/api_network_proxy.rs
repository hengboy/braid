//! Host-wide outbound network proxy setting endpoints.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use braid_core::error::CoreError;
use braid_core::proxy::{ProxyMode, ProxySettings, ProxySource, ProxyStatus};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{NetworkProxyStatus, UpdateNetworkProxyRequest};

use crate::router::ApiError;
use crate::state::ServerState;

pub(crate) async fn get_network_proxy(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<NetworkProxyStatus>, ApiError> {
    let proxy = require_proxy(&state)?;
    Ok(Json(to_wire(proxy.status_refreshed().await)))
}

pub(crate) async fn update_network_proxy(
    State(state): State<Arc<ServerState>>,
    body: Result<Json<UpdateNetworkProxyRequest>, JsonRejection>,
) -> Result<Json<NetworkProxyStatus>, ApiError> {
    let proxy = require_proxy(&state)?;
    let Json(request) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    let mode = match request.mode.trim() {
        "auto" => ProxyMode::Auto,
        "manual" => ProxyMode::Manual,
        other => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("unknown network proxy mode `{other}`; expected `auto` or `manual`"),
            ));
        }
    };
    let settings = ProxySettings {
        mode,
        manual_url: request.manual_url,
    };
    let status = proxy
        .update_settings(settings)
        .await
        .map_err(|error| match error {
            CoreError::InvalidInput(message) | CoreError::InvalidRequest(message) => {
                ApiError::bad_request(ErrorCode::ValidationFailed, message)
            }
            other => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                other.to_string(),
            ),
        })?;
    Ok(Json(to_wire(status)))
}

fn require_proxy(state: &ServerState) -> Result<&Arc<braid_core::proxy::ProxyRuntime>, ApiError> {
    state.proxy.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::InvalidState,
            "network proxy runtime is unavailable on this host",
        )
    })
}

fn to_wire(status: ProxyStatus) -> NetworkProxyStatus {
    NetworkProxyStatus {
        mode: match status.mode {
            ProxyMode::Auto => "auto",
            ProxyMode::Manual => "manual",
        }
        .to_owned(),
        manual_url: status.manual_url,
        effective_url: status.effective_url,
        source: match status.source {
            ProxySource::Manual => "manual",
            ProxySource::System => "system",
            ProxySource::Environment => "environment",
            ProxySource::None => "none",
        }
        .to_owned(),
        error: status.error,
    }
}
