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
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use braid_core::host_registry::{
    HostRegistry, NewRemoteHost, RemoteHostRotation, RemoteHostUpdate, same_origin,
    validate_base_url,
};
use braid_protocol::domain::ServerEvent;
use braid_protocol::error::ErrorCode;
use braid_protocol::host::HostKind;
use braid_protocol::http::{
    CreateRemoteHostRequest, PairRequest, PairResponse, RemoteHostSummary, RemoteHostsResponse,
    UpdateRemoteHostRequest,
};
use braid_protocol::rpc::EventEnvelope;

use crate::api_auth::CredentialTransport;
use crate::router::ApiError;
use crate::state::ServerState;

/// Device name a redemption registers on the peer, so the peer's token list stays readable.
const REDEEMED_DEVICE_NAME: &str = "braid";
/// Peer path redeeming a one-time pairing code for a device token.
const PAIR_PATH: &str = "/api/auth/pair";
/// Upper bound on one pairing redemption, covering connect, request and body read.
const REDEMPTION_TIMEOUT: Duration = Duration::from_secs(5);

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

    validate_base_url(&base_url).map_err(|_| invalid_base_url())?;
    let credential = credential_from(pairing_code, token)?.ok_or_else(missing_credential)?;
    let (token, token_id) = resolve_credential(&base_url, credential).await?;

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
///
/// A metadata-only edit and an edit that keeps the peer on its own origin need no credential. The
/// host is read before any redemption, so an unknown identifier never causes an outbound request,
/// and a different origin is only adopted together with a credential issued for it.
pub(crate) async fn update_host(
    State(state): State<Arc<ServerState>>,
    Path(host_id): Path<String>,
    body: Result<Json<UpdateRemoteHostRequest>, JsonRejection>,
) -> Result<Json<RemoteHostSummary>, ApiError> {
    require_local_embedded(&state)?;
    let registry = require_registry(&state)?;
    let Json(body) = body.map_err(rejection)?;

    if let Some(base_url) = body.base_url.as_deref() {
        validate_base_url(base_url).map_err(|_| invalid_base_url())?;
    }
    let credential = credential_from(body.pairing_code, body.token)?;

    let existing = registry.get(&host_id).await?;
    let target_base_url = body
        .base_url
        .clone()
        .unwrap_or_else(|| existing.base_url.clone());
    let rotates = credential.is_some() || !same_origin(&existing.base_url, &target_base_url);
    if rotates && credential.is_none() {
        return Err(origin_change_needs_credential());
    }

    let summary = match credential {
        Some(credential) => {
            let (token, token_id) = resolve_credential(&target_base_url, credential).await?;
            registry
                .rotate(
                    &host_id,
                    RemoteHostRotation {
                        display_name: body.display_name,
                        base_url: body.base_url,
                        enabled: body.enabled,
                        token,
                        token_id,
                    },
                )
                .await?
        }
        None => {
            registry
                .update(
                    &host_id,
                    RemoteHostUpdate {
                        display_name: body.display_name,
                        base_url: body.base_url,
                        enabled: body.enabled,
                    },
                )
                .await?
        }
    };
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
///
/// The peer token is a live credential, so it is only handed to a caller that presents its own
/// Bearer token: a browser session cookie is ambient authority that a foreign page could ride on,
/// and the response is marked uncacheable so no intermediate store keeps the secret.
pub(crate) async fn host_credentials(
    State(state): State<Arc<ServerState>>,
    Path(host_id): Path<String>,
    axum::Extension(transport): axum::Extension<CredentialTransport>,
) -> Result<Response, ApiError> {
    if transport != CredentialTransport::Bearer {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "peer credentials are available only to a Bearer token",
        ));
    }
    require_local_embedded(&state)?;
    let registry = require_registry(&state)?;
    let credentials = registry.credentials(&host_id).await?;
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(credentials),
    )
        .into_response())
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

/// One credential a registration or edit may carry.
enum Credential {
    /// One-time code redeemed on the peer for a device token.
    PairingCode(String),
    /// Device token already issued by the peer.
    Token(String),
}

/// Split the credential fields of a request, refusing a dual or blank submission.
///
/// `Ok(None)` means neither field was supplied, which a metadata-only edit accepts.
fn credential_from(
    pairing_code: Option<String>,
    token: Option<String>,
) -> Result<Option<Credential>, ApiError> {
    match (trimmed(pairing_code)?, trimmed(token)?) {
        (Some(_), Some(_)) => Err(dual_credentials()),
        (Some(code), None) => Ok(Some(Credential::PairingCode(code))),
        (None, Some(token)) => Ok(Some(Credential::Token(token))),
        (None, None) => Ok(None),
    }
}

/// Trim a supplied credential, refusing one that carries no value at all.
fn trimmed(value: Option<String>) -> Result<Option<String>, ApiError> {
    match value {
        None => Ok(None),
        Some(value) => {
            let value = value.trim();
            if value.is_empty() {
                Err(blank_credential())
            } else {
                Ok(Some(value.to_owned()))
            }
        }
    }
}

/// Turn a credential into the token to store and its peer-side identifier.
///
/// An explicit token is used as supplied and needs no identifier, so the registry mints a fresh one;
/// a pairing code is redeemed against the peer it will be stored for.
async fn resolve_credential(
    base_url: &str,
    credential: Credential,
) -> Result<(String, Option<String>), ApiError> {
    match credential {
        Credential::Token(token) => Ok((token, None)),
        Credential::PairingCode(pairing_code) => {
            let paired = redeem_pairing_code(base_url, &pairing_code).await?;
            Ok((paired.token, Some(paired.token_id)))
        }
    }
}

/// Redeem `pairing_code` on the peer described by `base_url` for a device token.
///
/// `base_url` is validated into a plain `http` or `https` endpoint before the client is built, so a
/// hostile scheme, embedded credentials or a malformed address never causes an outbound request or
/// a registry change. Redirects are not followed, and every request is bounded, so a peer that
/// answers with a 3xx or never answers has failed the redemption.
///
/// Every failure past validation carries one generic message, because a transport error, a status
/// code or an unparsable body would otherwise turn this endpoint into a reachability oracle for
/// arbitrary addresses.
async fn redeem_pairing_code(base_url: &str, pairing_code: &str) -> Result<PairResponse, ApiError> {
    validate_base_url(base_url).map_err(|_| invalid_base_url())?;
    let url = pairing_endpoint(base_url)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REDEMPTION_TIMEOUT)
        .connect_timeout(REDEMPTION_TIMEOUT)
        .build()
        .map_err(|_| redemption_failed())?;
    let response = client
        .post(url)
        .json(&PairRequest {
            pairing_code: pairing_code.to_owned(),
            device_name: REDEEMED_DEVICE_NAME.to_owned(),
        })
        .send()
        .await
        .map_err(|_| redemption_failed())?;
    if !response.status().is_success() {
        return Err(redemption_failed());
    }
    response
        .json::<PairResponse>()
        .await
        .map_err(|_| redemption_failed())
}

/// Resolve the pairing endpoint of an address that already passed validation.
fn pairing_endpoint(base_url: &str) -> Result<reqwest::Url, ApiError> {
    reqwest::Url::parse(&format!("{}{PAIR_PATH}", base_url.trim_end_matches('/')))
        .map_err(|_| invalid_base_url())
}

/// Rejection of a peer address that is not a plain absolute `http`/`https` URL.
fn invalid_base_url() -> ApiError {
    ApiError::bad_request(
        ErrorCode::ValidationFailed,
        "base_url must be an absolute http or https URL without credentials",
    )
}

/// Rejection of a request that supplies both credential kinds at once.
fn dual_credentials() -> ApiError {
    ApiError::bad_request(
        ErrorCode::ValidationFailed,
        "supply either a pairing code or a token, not both",
    )
}

/// Rejection of a credential field that is present but empty.
fn blank_credential() -> ApiError {
    ApiError::bad_request(
        ErrorCode::ValidationFailed,
        "a pairing code or token must not be blank",
    )
}

/// Rejection of a registration that carries no credential at all.
fn missing_credential() -> ApiError {
    ApiError::bad_request(
        ErrorCode::ValidationFailed,
        "a token or pairing code is required",
    )
}

/// Rejection of an edit that moves the peer to another origin without a credential.
fn origin_change_needs_credential() -> ApiError {
    ApiError::bad_request(
        ErrorCode::ValidationFailed,
        "changing the host origin requires a token or pairing code",
    )
}

/// The single generic failure for a redemption that produced no token.
///
/// It intentionally names neither the target host, the response status nor the transport detail, so
/// a caller cannot use this endpoint to probe addresses it cannot reach.
fn redemption_failed() -> ApiError {
    ApiError::bad_request(ErrorCode::ValidationFailed, "pairing redemption failed")
}

/// Render a body rejection as the canonical validation failure.
fn rejection(rejection: JsonRejection) -> ApiError {
    ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
}
