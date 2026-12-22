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

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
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
pub(crate) const REDEMPTION_TIMEOUT: Duration = Duration::from_secs(5);
/// Largest pairing response body accepted, so a hostile peer cannot stream without bound.
const MAX_PAIR_RESPONSE_BYTES: usize = 64 * 1024;
/// Cloud metadata IPv4 endpoints refused on top of the link-local block.
const BLOCKED_METADATA_V4: [Ipv4Addr; 5] = [
    Ipv4Addr::new(169, 254, 169, 254),
    Ipv4Addr::new(169, 254, 170, 2),
    Ipv4Addr::new(169, 254, 0, 23),
    Ipv4Addr::new(100, 100, 100, 200),
    Ipv4Addr::new(192, 0, 0, 192),
];
/// AWS IPv6 metadata endpoint refused on top of the link-local block.
const BLOCKED_METADATA_V6: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);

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
    let (token, token_id) = resolve_credential(
        &base_url,
        credential,
        &state.pairing_allowed_hosts,
        state.pairing_redemption_timeout,
        state.proxy.as_deref(),
    )
    .await?;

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
            let (token, token_id) = resolve_credential(
                &target_base_url,
                credential,
                &state.pairing_allowed_hosts,
                state.pairing_redemption_timeout,
                state.proxy.as_deref(),
            )
            .await?;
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
    allowed_hosts: &[String],
    timeout: Duration,
    proxy: Option<&braid_core::proxy::ProxyRuntime>,
) -> Result<(String, Option<String>), ApiError> {
    match credential {
        Credential::Token(token) => Ok((token, None)),
        Credential::PairingCode(pairing_code) => {
            let paired =
                redeem_pairing_code(base_url, &pairing_code, allowed_hosts, timeout, proxy).await?;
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
///
/// The peer host is resolved and validated before the client is built: link-local, metadata and
/// other non-routable targets are refused, while loopback, RFC1918, Tailscale and other private
/// ranges stay usable. The validated addresses are pinned into the client with
/// `resolve_to_addrs`, so a second DNS answer cannot redirect the request (DNS rebinding).
async fn redeem_pairing_code(
    base_url: &str,
    pairing_code: &str,
    allowed_hosts: &[String],
    timeout: Duration,
    proxy: Option<&braid_core::proxy::ProxyRuntime>,
) -> Result<PairResponse, ApiError> {
    validate_base_url(base_url).map_err(|_| invalid_base_url())?;
    let url = pairing_endpoint(base_url)?;
    let pinned = resolve_pairing_target(&url, allowed_hosts).await?;
    let client =
        pairing_client(pinned.as_ref(), timeout, proxy).map_err(|_| redemption_failed())?;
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
    read_bounded_pair_response(response).await
}

/// Build the pairing HTTP client, pinning any validated DNS answers to the peer host.
fn pairing_client(
    pinned: Option<&(String, Vec<SocketAddr>)>,
    timeout: Duration,
    proxy: Option<&braid_core::proxy::ProxyRuntime>,
) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(timeout);
    builder = match proxy {
        Some(proxy) => proxy.configure_reqwest(builder),
        None => builder.no_proxy(),
    };
    if let Some((host, addrs)) = pinned {
        builder = builder.resolve_to_addrs(host, addrs);
    }
    builder.build()
}

/// Resolve the peer host of `url` into the pinned address list the client must use.
///
/// An IP literal returns `None` because the URL already names that address; a domain returns the
/// resolved addresses after every one of them has been validated.
async fn resolve_pairing_target(
    url: &reqwest::Url,
    allowed_hosts: &[String],
) -> Result<Option<(String, Vec<SocketAddr>)>, ApiError> {
    let raw_host = url.host_str().ok_or_else(invalid_base_url)?;
    let host = raw_host.trim_start_matches('[').trim_end_matches(']');
    let allowed = host_allowed(host, allowed_hosts);
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !allowed && is_blocked_ip(ip) {
            return Err(redemption_failed());
        }
        return Ok(None);
    }
    let port = url.port_or_known_default().ok_or_else(invalid_base_url)?;
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| redemption_failed())?
        .collect();
    if addrs.is_empty() {
        return Err(redemption_failed());
    }
    if !allowed && addrs.iter().any(|addr| is_blocked_ip(addr.ip())) {
        return Err(redemption_failed());
    }
    Ok(Some((host.to_owned(), addrs)))
}

/// Read at most [`MAX_PAIR_RESPONSE_BYTES`] of a successful pairing response and decode it.
async fn read_bounded_pair_response(
    mut response: reqwest::Response,
) -> Result<PairResponse, ApiError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PAIR_RESPONSE_BYTES as u64)
    {
        return Err(redemption_failed());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| redemption_failed())? {
        if body.len() + chunk.len() > MAX_PAIR_RESPONSE_BYTES {
            return Err(redemption_failed());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| redemption_failed())
}

/// Whether `host` appears in the operator's `pairing_allowed_hosts` escape hatch.
fn host_allowed(host: &str, allowed_hosts: &[String]) -> bool {
    let host = normalize_host(host);
    allowed_hosts
        .iter()
        .any(|allowed| normalize_host(allowed) == host)
}

/// Normalize a host name or IP literal for exact allowlist comparison.
fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// Whether an address is refused as a pairing target.
///
/// Loopback, RFC1918, Tailscale/CGNAT and other private ranges remain allowed; link-local
/// (`169.254.0.0/16`, `fe80::/10`), cloud metadata, unspecified, broadcast and multicast ranges
/// are refused.
fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_blocked_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(mapped) => is_blocked_v4(mapped),
            None => is_blocked_v6(ip),
        },
    }
}

fn is_blocked_v4(ip: Ipv4Addr) -> bool {
    ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || BLOCKED_METADATA_V4.contains(&ip)
}

fn is_blocked_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    let link_local = (segments[0] & 0xffc0) == 0xfe80;
    link_local || ip.is_unspecified() || ip.is_multicast() || ip == BLOCKED_METADATA_V6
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

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, SocketAddr};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::response::Response;
    use braid_protocol::http::PairResponse;
    use serde_json::{Value, json};

    use super::{
        ApiError, REDEMPTION_TIMEOUT, host_allowed, is_blocked_ip, pairing_client,
        redeem_pairing_code, resolve_pairing_target,
    };

    async fn error_message(error: ApiError) -> String {
        use axum::response::IntoResponse;
        let body = axum::body::to_bytes(error.into_response().into_body(), 1024 * 1024)
            .await
            .expect("error body");
        let value: Value = serde_json::from_slice(&body).expect("error json");
        value["message"].as_str().unwrap_or_default().to_owned()
    }

    /// Reply mode of a local pairing fixture.
    #[derive(Clone)]
    enum FixtureReply {
        Token(Value),
        Redirect(String),
        Oversized,
    }

    #[derive(Clone)]
    struct FixtureState {
        hits: Arc<AtomicUsize>,
        reply: FixtureReply,
    }

    async fn fixture_handler(
        axum::extract::State(state): axum::extract::State<FixtureState>,
    ) -> Response<Body> {
        state.hits.fetch_add(1, Ordering::SeqCst);
        match &state.reply {
            FixtureReply::Token(body) => {
                let mut response = Response::new(Body::from(body.to_string()));
                *response.status_mut() = StatusCode::OK;
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                response
            }
            FixtureReply::Redirect(location) => {
                let mut response = Response::new(Body::empty());
                *response.status_mut() = StatusCode::FOUND;
                response.headers_mut().insert(
                    header::LOCATION,
                    HeaderValue::from_str(location).expect("location"),
                );
                response
            }
            FixtureReply::Oversized => {
                let chunks = futures_util::stream::iter(
                    (0..3).map(|_| Ok::<_, std::io::Error>(vec![b'a'; 30 * 1024])),
                );
                let mut response = Response::new(Body::from_stream(chunks));
                *response.status_mut() = StatusCode::OK;
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                );
                response
            }
        }
    }

    async fn spawn_fixture(
        reply: FixtureReply,
    ) -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let hits = Arc::new(AtomicUsize::new(0));
        let state = FixtureState {
            hits: hits.clone(),
            reply,
        };
        let router = Router::new().fallback(fixture_handler).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fixture");
        let addr = listener.local_addr().expect("fixture address");
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("serve fixture");
        });
        (addr, hits, task)
    }

    fn pair_response(token: &str, token_id: &str) -> Value {
        json!({ "token": token, "token_id": token_id, "device_name": "braid" })
    }

    #[test]
    fn loopback_private_and_tailscale_targets_stay_allowed() {
        for ip in [
            "127.0.0.1",
            "127.0.0.2",
            "::1",
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "100.64.0.1",
            "100.100.1.1",
            "fd7a:115c:a1e0::1",
            "fc00::1",
            "::ffff:192.168.1.1",
        ] {
            let parsed: IpAddr = ip.parse().expect("ip literal");
            assert!(
                !is_blocked_ip(parsed),
                "{ip} must stay usable for private, loopback or Tailscale peers"
            );
        }
    }

    #[test]
    fn link_local_and_cloud_metadata_targets_are_blocked() {
        for ip in [
            "169.254.0.1",
            "169.254.169.254",
            "169.254.170.2",
            "169.254.0.23",
            "100.100.100.200",
            "192.0.0.192",
            "fe80::1",
            "febf:ffff::1",
            "fd00:ec2::254",
            "::ffff:169.254.169.254",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "ff02::1",
            "255.255.255.255",
        ] {
            let parsed: IpAddr = ip.parse().expect("ip literal");
            assert!(
                is_blocked_ip(parsed),
                "{ip} must be refused as a pairing target"
            );
        }
    }

    #[test]
    fn allowlist_matches_only_the_named_host() {
        let allowed = vec!["Tailscale-Node.".to_owned(), "169.254.169.254".to_owned()];
        assert!(host_allowed("tailscale-node", &allowed));
        assert!(host_allowed("169.254.169.254", &allowed));
        assert!(host_allowed("[::1]", &["::1".to_owned()]));
        assert!(!host_allowed("169.254.169.253", &allowed));
        assert!(!host_allowed("other-node", &allowed));
    }

    #[tokio::test]
    async fn metadata_literal_is_refused_unless_allowlisted() {
        let url = reqwest::Url::parse("http://169.254.169.254/api/auth/pair").expect("url");
        assert!(
            resolve_pairing_target(&url, &[]).await.is_err(),
            "the metadata address must be refused before any request"
        );
        match resolve_pairing_target(&url, &["169.254.169.254".to_owned()]).await {
            Ok(pinned) => assert!(
                pinned.is_none(),
                "an explicit allowlist entry admits the literal address"
            ),
            Err(_) => panic!("allowlist escape hatch must admit the named host"),
        }
    }

    #[tokio::test]
    async fn redemption_refuses_link_local_and_metadata_targets_before_any_request() {
        for base_url in [
            "http://169.254.169.254",
            "http://169.254.170.2",
            "http://100.100.100.200",
            "http://[fe80::1]",
            "http://[fd00:ec2::254]",
        ] {
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                redeem_pairing_code(base_url, "code", &[], REDEMPTION_TIMEOUT, None),
            )
            .await
            .expect("blocked target must fail before connecting");
            match result {
                Ok(_) => panic!("{base_url} must be refused"),
                Err(error) => {
                    assert_eq!(
                        error_message(error).await,
                        "pairing redemption failed",
                        "{base_url} must fail generically"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn loopback_redemption_still_succeeds() {
        let (addr, hits, task) =
            spawn_fixture(FixtureReply::Token(pair_response("tok", "device"))).await;
        match redeem_pairing_code(
            &format!("http://{addr}"),
            "code",
            &[],
            REDEMPTION_TIMEOUT,
            None,
        )
        .await
        {
            Ok(paired) => assert_eq!(
                paired,
                PairResponse {
                    token: "tok".to_owned(),
                    token_id: "device".to_owned(),
                    device_name: "braid".to_owned(),
                }
            ),
            Err(_) => panic!("loopback peer may redeem"),
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let (target, target_hits, target_task) =
            spawn_fixture(FixtureReply::Token(pair_response("tok", "device"))).await;
        let (origin, origin_hits, origin_task) = spawn_fixture(FixtureReply::Redirect(format!(
            "http://{target}/api/auth/pair"
        )))
        .await;
        assert!(
            redeem_pairing_code(
                &format!("http://{origin}"),
                "code",
                &[],
                REDEMPTION_TIMEOUT,
                None
            )
            .await
            .is_err(),
            "a redirect must fail the redemption"
        );
        assert_eq!(
            target_hits.load(Ordering::SeqCst),
            0,
            "the redirect target must receive no request"
        );
        assert_eq!(origin_hits.load(Ordering::SeqCst), 1);
        target_task.abort();
        origin_task.abort();
    }

    #[tokio::test]
    async fn oversized_response_bodies_are_refused() {
        let (addr, hits, task) = spawn_fixture(FixtureReply::Oversized).await;
        match redeem_pairing_code(
            &format!("http://{addr}"),
            "code",
            &[],
            REDEMPTION_TIMEOUT,
            None,
        )
        .await
        {
            Ok(_) => panic!("a body over 64 KiB must fail"),
            Err(error) => assert_eq!(error_message(error).await, "pairing redemption failed"),
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn pinned_client_uses_the_validated_ip_without_another_dns_lookup() {
        let (addr, hits, task) =
            spawn_fixture(FixtureReply::Token(pair_response("tok", "device"))).await;
        let pinned = Some(("rebind.invalid".to_owned(), vec![addr]));
        let client = match pairing_client(pinned.as_ref(), REDEMPTION_TIMEOUT, None) {
            Ok(client) => client,
            Err(_) => panic!("pinned client must build"),
        };
        let response = match client
            .post(format!(
                "http://rebind.invalid:{}/api/auth/pair",
                addr.port()
            ))
            .json(&json!({ "pairing_code": "code", "device_name": "braid" }))
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => panic!("pinned request must not resolve rebind.invalid: {error}"),
        };
        assert!(
            response.status().is_success(),
            "pinned request returned {}",
            response.status()
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the pinned validated address must be the only endpoint contacted"
        );
        task.abort();
    }
}
