//! Router assembly, middleware stack, listener lifecycle and the shared HTTP error shape.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post};
use braid_core::error::CoreError;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::ErrorBody;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::api_attachments;
use crate::api_auth;
use crate::api_blobs;
use crate::api_diagnostics;
use crate::api_fs;
use crate::api_git;
use crate::api_health;
use crate::api_hosts;
use crate::api_projects;
use crate::config::memory_credential_present;
use crate::state::ServerState;
use crate::ws_pty;
use crate::ws_rpc;

/// Largest request body accepted by any endpoint; bulk data belongs in blobs.
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Overhead reserved for multipart boundaries, part headers and the `thread_id` field.
///
/// The upload route adds this to the advertised attachment ceiling for its raw body limit; the
/// file field itself is still checked against the exact ceiling while its bytes stream in.
const MULTIPART_OVERHEAD_BYTES: u64 = 1024 * 1024;

/// An HTTP failure rendered as the canonical [`ErrorBody`].
pub(crate) struct ApiError {
    status: StatusCode,
    body: ErrorBody,
}

impl ApiError {
    /// Build an error with an explicit status and code.
    pub(crate) fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            body: ErrorBody {
                code,
                message: message.into(),
                detail: None,
            },
        }
    }

    /// A caller-supplied value was rejected.
    pub(crate) fn bad_request(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    /// No credential was presented or it is invalid or revoked.
    pub(crate) fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthenticated,
            "authentication required",
        )
    }

    /// The addressed record does not exist.
    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, message)
    }
}

impl From<CoreError> for ApiError {
    fn from(error: CoreError) -> Self {
        match error {
            CoreError::InvalidHash => Self::bad_request(ErrorCode::BlobInvalidHash, "invalid hash"),
            CoreError::NotFound => Self::not_found("not found"),
            CoreError::Unauthorized(message) => Self::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                message,
            ),
            CoreError::RateLimited(message) => Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                message,
            ),
            CoreError::InvalidInput(message) => {
                Self::bad_request(ErrorCode::ValidationFailed, message)
            }
            CoreError::InvalidState(message) => {
                Self::new(StatusCode::CONFLICT, ErrorCode::InvalidState, message)
            }
            other => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                other.to_string(),
            ),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, axum::Json(self.body)).into_response()
    }
}

/// Build the complete application router for `state`.
pub fn build_router(state: Arc<ServerState>) -> Router {
    let protected = Router::new()
        .route("/auth/logout", post(api_auth::logout))
        .route("/auth/tokens", get(api_auth::list_tokens))
        .route("/auth/tokens/{token_id}", delete(api_auth::revoke_token))
        .route(
            "/projects",
            get(api_projects::list_projects).post(api_projects::create_project),
        )
        .route(
            "/projects/{project_id}",
            patch(api_projects::update_project),
        )
        .route(
            "/projects/{project_id}/threads",
            get(api_projects::list_threads),
        )
        .route(
            "/projects/{project_id}/workspaces",
            get(api_git::list_workspaces),
        )
        .route("/projects/{project_id}/diff", get(api_git::diff))
        .route(
            "/projects/{project_id}/commit-message",
            post(api_git::commit_message),
        )
        .route(
            "/projects/{project_id}/quick-actions",
            get(api_git::quick_actions),
        )
        .route(
            "/threads/{thread_id}/checkpoints",
            get(api_git::list_checkpoints),
        )
        .route(
            "/threads/{thread_id}/pull-requests",
            get(api_git::list_pull_requests),
        )
        .route(
            "/threads/{thread_id}/pull-requests/sync",
            post(api_git::sync_pull_requests),
        )
        .route("/threads/{thread_id}/turns", get(api_projects::list_turns))
        .route(
            "/threads/{thread_id}/attachments",
            get(api_attachments::list),
        )
        .route(
            "/attachments/{attachment_id}",
            get(api_attachments::download),
        )
        .route(
            "/workspaces/{workspace_id}/pty",
            get(api_git::list_pty_sessions).post(api_git::create_pty_session),
        )
        .route("/pty/{session_id}", delete(api_git::close_pty_session))
        .route("/blobs/{sha256}", get(api_blobs::get_blob))
        .route(
            "/hosts",
            get(api_hosts::list_hosts).post(api_hosts::create_host),
        )
        .route(
            "/hosts/{host_id}",
            patch(api_hosts::update_host).delete(api_hosts::delete_host),
        )
        .route(
            "/hosts/{host_id}/credentials",
            get(api_hosts::host_credentials).post(api_hosts::host_credentials),
        )
        .route("/fs/list", get(api_fs::list))
        .route("/diagnostics", get(api_diagnostics::export))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            api_auth::require_auth,
        ));

    let public = Router::new()
        .route("/health", get(api_health::health))
        .route("/auth/pair", post(api_auth::pair));

    // Uploads are the only body-carrying endpoint with a ceiling above the global limit, so they
    // are mounted beside the limited API subtree with their own route-level limit and auth gate.
    let upload_limit = usize::try_from(
        state
            .max_attachment_bytes
            .saturating_add(MULTIPART_OVERHEAD_BYTES),
    )
    .unwrap_or(usize::MAX);
    let uploads = Router::new()
        .route("/attachments", post(api_attachments::upload))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            api_auth::require_auth,
        ))
        .layer(DefaultBodyLimit::max(upload_limit));

    let limited = Router::new()
        .nest("/api", public.merge(protected))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES));

    let mut router = limited
        .merge(Router::new().nest("/api", uploads))
        .route("/ws/rpc", get(ws_rpc::handler))
        .route("/ws/pty/{session_id}", get(ws_pty::handler))
        .with_state(state.clone());

    if let Some(web_dist) = &state.config.web_dist {
        let index = web_dist.join("index.html");
        // Missing files fall back to the SPA entry point with the fallback service's own status, so
        // a client-side route answers `200` instead of a `404` that carries the same body.
        let static_router = Router::new()
            // An unmatched API or WebSocket path is a client error, never a client-side route, so
            // the SPA fallback must not swallow it.
            .route("/api", any(unmatched_api))
            .route("/api/{*rest}", any(unmatched_api))
            .route("/ws", any(unmatched_api))
            .route("/ws/{*rest}", any(unmatched_api))
            .with_state(state.clone())
            .fallback_service(ServeDir::new(web_dist).fallback(ServeFile::new(index)));
        router = router.fallback_service(static_router);
    } else if state.embedded_web.is_some() {
        // Without a `web_dist` override the compiled-in bundle answers every path; an exact asset
        // is served from the table and any unknown client route falls back to its SPA entry point.
        let static_router = Router::new()
            // An unmatched API or WebSocket path is a client error, never a client-side route.
            .route("/api", any(unmatched_api))
            .route("/api/{*rest}", any(unmatched_api))
            .route("/ws", any(unmatched_api))
            .route("/ws/{*rest}", any(unmatched_api))
            .fallback(embedded_asset)
            .with_state(state.clone());
        router = router.fallback_service(static_router);
    }

    router
        .layer(CompressionLayer::new())
        .layer(cors_layer(&state.config.allowed_origins))
        .layer(TraceLayer::new_for_http())
}

/// Terminal handler for an unmatched API or WebSocket path under the static fallback router.
async fn unmatched_api() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// Serve the compiled-in web client: an exact embedded asset, otherwise the SPA index.
///
/// The index answers `/` and every client-side route so a deep link survives a reload, while an
/// unmatched API or WebSocket path stays a plain `404` instead of being rewritten to HTML.
async fn embedded_asset(State(state): State<Arc<ServerState>>, uri: Uri) -> Response {
    let Some(assets) = state.embedded_web.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some((body, mime)) = assets.get(uri.path().trim_start_matches('/')) {
        return (StatusCode::OK, [(header::CONTENT_TYPE, mime)], body).into_response();
    }
    let path = uri.path();
    if path == "/api" || path.starts_with("/api/") || path == "/ws" || path.starts_with("/ws/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match assets.get("index.html") {
        Some((body, mime)) => {
            (StatusCode::OK, [(header::CONTENT_TYPE, mime)], body).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// A running listener that can be addressed and shut down.
pub struct ServerHandle {
    addr: SocketAddr,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl ServerHandle {
    /// Address the listener actually bound, including the resolved ephemeral port.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stop serving and release the listener. Calling it again is a no-op.
    pub async fn shutdown(&self) {
        let mut slot = self.task.lock().await;
        if let Some(task) = slot.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

/// Bind the configured address and serve until the returned handle is shut down.
///
/// A non-loopback bind is refused before the socket is opened unless a paired device, a memory
/// credential or an active pairing flow exists, so an unauthenticated listener is never exposed.
pub async fn serve(state: Arc<ServerState>) -> Result<ServerHandle, CoreError> {
    ensure_bindable(&state).await?;
    let listener = tokio::net::TcpListener::bind(state.config.bind).await?;
    let addr = listener.local_addr()?;
    let router = build_router(state);
    let task = tokio::spawn(async move {
        let service = router.into_make_service_with_connect_info::<SocketAddr>();
        if let Err(error) = axum::serve(listener, service).await {
            tracing::error!(%error, "server stopped serving");
        }
    });
    Ok(ServerHandle {
        addr,
        task: Mutex::new(Some(task)),
    })
}

/// Fail closed before binding an address reachable from other machines.
async fn ensure_bindable(state: &ServerState) -> Result<(), CoreError> {
    let config = &state.config;
    if config.bind.ip().is_loopback()
        || config.allow_non_loopback
        || config.pairing_required
        || memory_credential_present()
    {
        return Ok(());
    }
    let has_device = state
        .tokens
        .list_tokens()
        .await?
        .iter()
        .any(|token| token.revoked_at.is_none());
    if has_device {
        return Ok(());
    }
    Err(CoreError::Unauthorized(
        "refusing to bind a non-loopback address without credentials or an active pairing flow"
            .to_owned(),
    ))
}

/// The authority component of an absolute origin, when it has one.
pub(crate) fn origin_authority(origin: &str) -> Option<&str> {
    let rest = origin
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(origin);
    let authority = rest.split('/').next()?;
    (!authority.is_empty()).then_some(authority)
}

/// Whether `origin` addresses the listener identified by `host`.
pub(crate) fn origin_is_same_authority(origin: &str, host: Option<&str>) -> bool {
    host.is_some_and(|host| origin_authority(origin) == Some(host))
}

/// Browser CORS policy: the same exact origins allowed for the WebSocket, with credentials.
///
/// A listener with no configured origins grants nothing to a foreign page; it only mirrors the
/// request's own origin when that origin addresses this listener, so an empty configuration can
/// never widen the surface into a wildcard.
fn cors_layer(allowed_origins: &[String]) -> CorsLayer {
    let origins: Vec<HeaderValue> = allowed_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect();
    let layer = CorsLayer::new()
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::PATCH,
            axum::http::Method::DELETE,
            axum::http::Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            header::COOKIE,
        ]);
    if origins.is_empty() {
        layer.allow_origin(AllowOrigin::predicate(|origin, parts| {
            let host = parts
                .headers
                .get(header::HOST)
                .and_then(|value| value.to_str().ok());
            origin
                .to_str()
                .ok()
                .is_some_and(|origin| origin_is_same_authority(origin, host))
        }))
    } else {
        layer
            .allow_origin(AllowOrigin::list(origins))
            .allow_credentials(true)
    }
}
