//! Federation registry endpoints: the peer hosts this listener federates with.
//!
//! Administration belongs to the embedded desktop host only, because a paired browser talks to a
//! remote-headless host that the operator cannot reconfigure from there. Every route therefore
//! starts with the same host-kind refusal, so a remote listener answers `forbidden` without
//! touching its registry or secret store.
//!
//! A registration either carries an explicit device token or redeems a one-time pairing code
//! against the peer's own `/api/auth/pair`; the redeemed token is handed straight to
//! [`braid_core::host_registry::HostRegistry`], which is the only writer of the secret backend, so
//! the plaintext credential never reaches a response body, a log line or the database.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use braid_core::host_registry::{HostRegistry, NewRemoteHost, RemoteHostUpdate};
use braid_protocol::domain::ServerEvent;
use braid_protocol::error::ErrorCode;
use braid_protocol::host::HostKind;
use braid_protocol::http::{
    CreateRemoteHostRequest, PairRequest, PairResponse, RemoteHostCredentialsResponse,
    RemoteHostSummary, RemoteHostsResponse, UpdateRemoteHostRequest,
};
use braid_protocol::rpc::EventEnvelope;

use crate::router::ApiError;
use crate::state::ServerState;

/// Device name a redemption registers on the peer, so the peer's token list stays readable.
const REDEEMED_DEVICE_NAME: &str = "braid";
/// Peer path redeeming a one-time pairing code for a device token.
const PAIR_PATH: &str = "/api/auth/pair";

/// List the registered peer hosts.
pub(crate) async fn list_hosts(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<RemoteHostsResponse>, ApiError> {
    require_local_embedded(&state)?;
    let registry = require_registry(&state)?;
    Ok(Json(RemoteHostsResponse {
        hosts: registry.list().await?,
    }))
}

/// Register a peer host from an explicit token or a redeemed pairing code.
pub(crate) async fn create_host(
    State(state): State<Arc<ServerState>>,
    body: Result<Json<CreateRemoteHostRequest>, JsonRejection>,
) -> Result<Json<RemoteHostSummary>, ApiError> {
    require_local_embedded(&state)?;
    let registry = require_registry(&state)?;
    let Json(body) = body.map_err(rejection)?;
    let CreateRemoteHostRequest {
        display_name,
        base_url,
        pairing_code,
        token,
    } = body;

    let (token, token_id) = match (token, pairing_code) {
        (Some(token), _) => (token, None),
        (None, Some(pairing_code)) => {
            let paired = redeem_pairing_code(&base_url, &pairing_code).await?;
            (paired.token, Some(paired.token_id))
        }
        (None, None) => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "a token or pairing code is required",
            ));
        }
    };

    let summary = registry
        .create(NewRemoteHost {
            display_name,
            base_url,
            token,
            token_id,
        })
        .await?;
    publish_host_list(&state, registry).await?;
    Ok(Json(summary))
}

/// Replace the supplied fields of one registered peer host.
pub(crate) async fn update_host(
    State(state): State<Arc<ServerState>>,
    Path(host_id): Path<String>,
    body: Result<Json<UpdateRemoteHostRequest>, JsonRejection>,
) -> Result<Json<RemoteHostSummary>, ApiError> {
    require_local_embedded(&state)?;
    let registry = require_registry(&state)?;
    let Json(body) = body.map_err(rejection)?;
    let summary = registry
        .update(
            &host_id,
            RemoteHostUpdate {
                display_name: body.display_name,
                base_url: body.base_url,
                enabled: body.enabled,
            },
        )
        .await?;
    publish_host_list(&state, registry).await?;
    Ok(Json(summary))
}

/// Forget one registered peer host and the token stored for it.
///
/// The response carries the registry as it stands afterwards, so a client that deletes the last
/// host reads the same empty list the broadcast announced.
pub(crate) async fn delete_host(
    State(state): State<Arc<ServerState>>,
    Path(host_id): Path<String>,
) -> Result<Json<RemoteHostsResponse>, ApiError> {
    require_local_embedded(&state)?;
    let registry = require_registry(&state)?;
    registry.delete(&host_id).await?;
    Ok(Json(publish_host_list(&state, registry).await?))
}

/// Resolve the connection endpoints and the stored device token of one peer host.
pub(crate) async fn host_credentials(
    State(state): State<Arc<ServerState>>,
    Path(host_id): Path<String>,
) -> Result<Json<RemoteHostCredentialsResponse>, ApiError> {
    require_local_embedded(&state)?;
    let registry = require_registry(&state)?;
    Ok(Json(registry.credentials(&host_id).await?))
}

/// Refuse the route unless this listener is the embedded host the operator administers.
fn require_local_embedded(state: &ServerState) -> Result<(), ApiError> {
    if state.config.host_kind == HostKind::LocalEmbedded {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        ErrorCode::Forbidden,
        "remote host administration is available on the embedded host only",
    ))
}

/// Borrow the registry a local embedded host always injects.
fn require_registry(state: &ServerState) -> Result<&Arc<HostRegistry>, ApiError> {
    state.host_registry.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "the remote host registry is unavailable",
        )
    })
}

/// Publish one freshly read host list on the host-scoped stream and return it.
///
/// The list is read back after the mutation so every subscriber observes the committed registry
/// rather than the single row the mutation returned.
async fn publish_host_list(
    state: &ServerState,
    registry: &HostRegistry,
) -> Result<RemoteHostsResponse, ApiError> {
    let hosts = registry.list().await?;
    state.runtime.bus().broadcast(EventEnvelope {
        seq: 0,
        stream_id: format!("host:{}", state.identity.host_id),
        event: ServerEvent::RemoteHostsUpdated {
            hosts: hosts.clone(),
        },
    });
    Ok(RemoteHostsResponse { hosts })
}

/// Redeem `pairing_code` on the peer described by `base_url` for a device token.
///
/// Any transport or status failure is reported as a validation failure of the registration
/// request: the caller supplied a peer address and code that did not produce a token, and the
/// peer's own error text stays out of the response.
async fn redeem_pairing_code(base_url: &str, pairing_code: &str) -> Result<PairResponse, ApiError> {
    let url = format!("{}{PAIR_PATH}", base_url.trim_end_matches('/'));
    let response = reqwest::Client::new()
        .post(url)
        .json(&PairRequest {
            pairing_code: pairing_code.to_owned(),
            device_name: REDEEMED_DEVICE_NAME.to_owned(),
        })
        .send()
        .await
        .map_err(|error| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("pairing redemption failed: {error}"),
            )
        })?;
    if !response.status().is_success() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            format!(
                "pairing redemption failed with status {}",
                response.status()
            ),
        ));
    }
    response.json::<PairResponse>().await.map_err(|error| {
        ApiError::bad_request(
            ErrorCode::ValidationFailed,
            format!("pairing redemption returned an unusable response: {error}"),
        )
    })
}

/// Render a body rejection as the canonical validation failure.
fn rejection(rejection: JsonRejection) -> ApiError {
    ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
}
