//! HTTP authentication boundary, device pairing and token administration.

use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use braid_core::auth::AuthContext;
use braid_core::now_ms;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    AuthTokenInfo, AuthTokensResponse, LogoutResponse, PairRequest, PairResponse,
};
use sha2::{Digest, Sha256};

use crate::router::{ApiError, origin_accepted};
use crate::state::ServerState;

/// Cookie carrying the paired session token.
const SESSION_COOKIE: &str = "braid_session";

/// Credential a request authenticated with.
///
/// Recorded as a request extension so a handler that must stay Bearer-only can refuse a browser
/// session without inspecting headers again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CredentialTransport {
    /// `Authorization: Bearer <token>`.
    Bearer,
    /// The `braid_session` cookie.
    Cookie,
}

/// Reject any `/api/*` request that does not carry a valid Bearer or session-cookie credential.
///
/// A cookie is ambient authority that a foreign page can ride on, so every state-changing method
/// authenticated that way must also prove its browser context. A Bearer token is held by the
/// caller itself and never needs that proof.
pub(crate) async fn require_auth(
    State(state): State<Arc<ServerState>>,
    mut request: Request,
    next: Next,
) -> Response {
    match credential(&state, request.headers()).await {
        Some((context, transport)) => {
            let unsafe_method = matches!(
                request.method().as_str(),
                "POST" | "PATCH" | "PUT" | "DELETE"
            );
            if transport == CredentialTransport::Cookie
                && unsafe_method
                && !cookie_csrf_accepted(&state, request.headers())
            {
                return ApiError::new(
                    StatusCode::FORBIDDEN,
                    ErrorCode::Forbidden,
                    "a cookie-authenticated request requires an accepted Origin or Sec-Fetch-Site",
                )
                .into_response();
            }
            request.extensions_mut().insert(context);
            request.extensions_mut().insert(transport);
            next.run(request).await
        }
        None => ApiError::unauthorized().into_response(),
    }
}

/// Whether a cookie-authenticated state-changing request proves it came from this application.
///
/// A supplied Origin must pass the shared policy. Without one, a browser names its own site in
/// `Sec-Fetch-Site`; a request with neither header and no authority cannot come from a browser and
/// its caller already holds the cookie.
fn cookie_csrf_accepted(state: &ServerState, headers: &HeaderMap) -> bool {
    match headers.get(header::ORIGIN) {
        Some(origin) => origin
            .to_str()
            .ok()
            .is_some_and(|origin| origin_accepted(state, headers, origin)),
        None if headers.contains_key(header::HOST) => headers
            .get("sec-fetch-site")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("same-origin")),
        None => true,
    }
}

/// Redeem a one-time pairing code for a persisted device token and a hardened session cookie.
pub(crate) async fn pair(
    State(state): State<Arc<ServerState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<PairRequest>,
) -> Response {
    let digest: [u8; 32] = Sha256::digest(body.pairing_code.as_bytes()).into();
    if state.was_redeemed(&digest) {
        return ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "pairing code is unknown, expired or already used",
        )
        .into_response();
    }

    let address = peer.ip().to_string();
    match state
        .pairing
        .redeem_from_ip(
            &body.pairing_code,
            now_ms(),
            &address,
            &body.device_name,
            &state.tokens,
        )
        .await
    {
        Ok((token, info)) => {
            state.remember_redeemed(digest);
            let cookie = secure(
                format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/"),
                &headers,
            );
            let response = PairResponse {
                token,
                token_id: info.token_id,
                device_name: info.device_name,
            };
            ([(header::SET_COOKIE, cookie)], Json(response)).into_response()
        }
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Clear the session cookie and revoke the persisted token that authenticated the call.
pub(crate) async fn logout(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    axum::Extension(context): axum::Extension<AuthContext>,
) -> Response {
    if let Some(token_id) = context.token_id {
        let _ = state.tokens.revoke(&token_id).await;
    }
    let cookie = secure(
        format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"),
        &headers,
    );
    (
        [(header::SET_COOKIE, cookie)],
        Json(LogoutResponse { ok: true }),
    )
        .into_response()
}

/// Add the `Secure` attribute when the request shows an HTTPS browser or a TLS proxy.
///
/// A browser only sends an `https://` Origin for a secure page, and a proxy publishes the client
/// scheme in `X-Forwarded-Proto`; either signal means the cookie must never travel in cleartext.
fn secure(cookie: String, headers: &HeaderMap) -> String {
    let forwarded = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("https"));
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(crate::router::origin_is_https);
    if forwarded || origin {
        format!("{cookie}; Secure")
    } else {
        cookie
    }
}

/// List every persisted device token, including revoked ones.
pub(crate) async fn list_tokens(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<AuthTokensResponse>, ApiError> {
    let tokens = state
        .tokens
        .list_tokens()
        .await?
        .into_iter()
        .map(|token| AuthTokenInfo {
            token_id: token.token_id,
            device_name: token.device_name,
            created_at: token.created_at,
            last_used_at: token.last_used_at,
            revoked_at: token.revoked_at,
        })
        .collect();
    Ok(Json(AuthTokensResponse { tokens }))
}

/// Revoke one persisted device token.
pub(crate) async fn revoke_token(
    State(state): State<Arc<ServerState>>,
    Path(token_id): Path<String>,
) -> Result<Json<LogoutResponse>, ApiError> {
    state.tokens.revoke(&token_id).await?;
    Ok(Json(LogoutResponse { ok: true }))
}

/// Resolve the credential presented by `headers`, preferring the Authorization header.
async fn credential(
    state: &ServerState,
    headers: &HeaderMap,
) -> Option<(AuthContext, CredentialTransport)> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        && let Some(token) = value.strip_prefix("Bearer ")
        && let Ok(Some(context)) = state.tokens.verify(token.trim()).await
    {
        return Some((context, CredentialTransport::Bearer));
    }
    let token = session_cookie(headers)?;
    state
        .tokens
        .verify(token)
        .await
        .ok()
        .flatten()
        .map(|context| (context, CredentialTransport::Cookie))
}

/// Extract the `braid_session` value from any Cookie header.
pub(crate) fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().strip_prefix(SESSION_COOKIE))
        .filter_map(|pair| pair.strip_prefix('='))
        .find(|token| !token.is_empty())
}
