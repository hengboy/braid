//! Authenticated local preview of active workspace or project markup in the built-in browser.
//!
//! Opening a preview validates one HTML, XHTML, SVG or XML file through the same confinement
//! rules as the read-only `/file` routes, ensures the project's default browser space trusts the
//! loopback preview origin, and answers a capability URL on a dedicated token-scoped loopback
//! listener. The listener binds `127.0.0.1:0` only, carries the unguessable grant token in the
//! path, serves regular files confined to the grant's canonical root with a fixed ceiling and
//! refuses escaped paths, symlinks leaving the root and host data directory files.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use braid_core::auth::{AuthContext, TokenService};
use braid_protocol::browser::UpdateBrowserPolicyRequest;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{OpenPreviewRequest, OpenPreviewResponse};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::api_files::{self, PreviewBoundary};
use crate::router::{ApiError, RateLimitClass, RateLimiter};
use crate::state::ServerState;

/// Lifetime of one issued preview grant.
const PREVIEW_GRANT_TTL: Duration = Duration::from_secs(60 * 60);

/// Oldest grants are evicted past this many live grants.
const MAX_PREVIEW_GRANTS: usize = 256;

/// Largest regular file the preview listener will serve.
const PREVIEW_ASSET_CEILING_BYTES: u64 = 16 * 1024 * 1024;

/// Entry file extensions a preview may open.
const PREVIEW_ENTRY_EXTENSIONS: [&str; 5] = ["html", "htm", "xhtml", "svg", "xml"];

/// The dedicated loopback preview listener and its in-memory grant table.
pub(crate) struct PreviewService {
    /// Port the listener bound on `127.0.0.1`.
    port: u16,
    /// Origin serving the preview listener.
    origin: String,
    /// Host data directory kept out of served roots when applicable.
    data_dir: PathBuf,
    /// In-memory capability grants keyed by unguessable token.
    grants: Mutex<GrantTable>,
    /// Listener task aborted on shutdown.
    task: Mutex<Option<JoinHandle<()>>>,
}

impl PreviewService {
    /// Bind `127.0.0.1:0` and start serving preview grants.
    pub(crate) async fn start(data_dir: &Path) -> io::Result<Arc<Self>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let service = Arc::new(Self {
            port,
            origin: format!("http://127.0.0.1:{port}"),
            data_dir: data_dir.to_path_buf(),
            grants: Mutex::new(GrantTable::default()),
            task: Mutex::new(None),
        });
        let router = Router::new()
            .route("/preview/{token}/{*path}", get(serve_preview))
            .with_state(Arc::downgrade(&service));
        let task = tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, router).await {
                tracing::error!(%error, "preview server stopped serving");
            }
        });
        *service
            .task
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(task);
        Ok(service)
    }

    /// Port the preview listener bound.
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    /// Loopback origin of the preview listener.
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }

    /// Issue one random grant rooted at the canonical `root`.
    pub(crate) fn issue_grant(&self, root: PathBuf, boundary: PreviewBoundary) -> String {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .issue(root, boundary)
    }

    /// Stop serving and release the listener.
    pub(crate) async fn shutdown(&self) {
        let task = self
            .task
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
    }

    /// Look up a live grant's canonical root and boundary.
    fn grant(&self, token: &str) -> Option<(PathBuf, PreviewBoundary)> {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .lookup(token)
    }
}

impl Drop for PreviewService {
    fn drop(&mut self) {
        let task = self
            .task
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(task) = task {
            task.abort();
        }
    }
}

/// One capability grant over a canonical root.
struct Grant {
    /// Canonical directory the grant may serve.
    root: PathBuf,
    /// Boundary label used in refusal messages.
    boundary: PreviewBoundary,
    /// Instant after which the grant is refused.
    expires_at: Instant,
}

/// Bounded in-memory grant table ordered oldest first.
#[derive(Default)]
struct GrantTable {
    grants: HashMap<String, Grant>,
    order: VecDeque<String>,
}

impl GrantTable {
    /// Create a random grant, evicting expired entries and then the oldest live grant past the cap.
    fn issue(&mut self, root: PathBuf, boundary: PreviewBoundary) -> String {
        let now = Instant::now();
        self.purge_expired(now);
        while self.grants.len() >= MAX_PREVIEW_GRANTS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.grants.remove(&oldest);
        }
        let token = TokenService::generate_token();
        self.order.push_back(token.clone());
        self.grants.insert(
            token.clone(),
            Grant {
                root,
                boundary,
                expires_at: now + PREVIEW_GRANT_TTL,
            },
        );
        token
    }

    /// Look up a live grant, refusing missing and expired tokens alike.
    fn lookup(&mut self, token: &str) -> Option<(PathBuf, PreviewBoundary)> {
        self.purge_expired(Instant::now());
        self.grants
            .get(token)
            .map(|grant| (grant.root.clone(), grant.boundary))
    }

    /// Drop expired grants and their order entries.
    fn purge_expired(&mut self, now: Instant) {
        self.grants.retain(|_, grant| grant.expires_at > now);
        let grants = &self.grants;
        self.order.retain(|token| grants.contains_key(token));
    }
}

/// Open one authenticated local preview and answer its capability URL.
pub(crate) async fn open(
    State(state): State<Arc<ServerState>>,
    Extension(context): Extension<AuthContext>,
    Extension(limiter): Extension<Arc<RateLimiter>>,
    body: Result<Json<OpenPreviewRequest>, JsonRejection>,
) -> Result<Json<OpenPreviewResponse>, ApiError> {
    limiter.check(RateLimitClass::FilePreview, &context)?;
    let Json(request) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;

    let workspace_id = non_empty(request.workspace_id.as_deref());
    let request_project_id = non_empty(request.project_id.as_deref());
    let (root, boundary, project_id) = match (workspace_id, request_project_id) {
        (Some(workspace_id), _) => {
            let boundary = PreviewBoundary::Workspace;
            let workspace = state
                .storage
                .get_workspace(workspace_id)
                .await?
                .ok_or_else(|| ApiError::not_found("workspace not found"))?;
            let root = tokio::fs::canonicalize(&workspace.worktree_path)
                .await
                .map_err(|error| boundary.io_error(error))?;
            (root, boundary, workspace.project_id)
        }
        (None, Some(project_id)) => {
            let boundary = PreviewBoundary::Project;
            let project = state
                .storage
                .get_project(project_id)
                .await?
                .ok_or_else(|| ApiError::not_found("project not found"))?;
            let root = tokio::fs::canonicalize(&project.root_path)
                .await
                .map_err(|error| boundary.io_error(error))?;
            (root, boundary, project.project_id)
        }
        (None, None) => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "workspace_id or project_id is required",
            ));
        }
    };

    if request.path.trim().is_empty() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "path is required",
        ));
    }
    let extension = Path::new(&request.path)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    if !extension
        .as_deref()
        .is_some_and(|value| PREVIEW_ENTRY_EXTENSIONS.contains(&value))
    {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "preview is only available for HTML, XHTML, SVG or XML files",
        ));
    }

    let canonical =
        api_files::confine_target(&root, Some(&state.data_dir), boundary, &request.path).await?;
    if canonical == root {
        return Err(boundary.root_is_not_a_file());
    }
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|error| boundary.io_error(error))?;
    if !metadata.is_file() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "only a regular file can be previewed",
        ));
    }
    let relative = canonical
        .strip_prefix(&root)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .map_err(|_| boundary.escaped())?;

    let preview = state.preview_service().await.map_err(|error| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Internal,
            format!("preview server could not start: {error}"),
        )
    })?;
    let gateway = state.installed_browser_gateway().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Internal,
            "browser gateway is unavailable",
        )
    })?;
    let space = gateway
        .service()
        .ensure_project_space(&project_id, Some("Browser"))
        .await?;
    let origin = preview.origin().to_owned();
    let port = preview.port();
    let mut policy = space.policy.clone();
    let mut policy_changed = false;
    if !policy.allowed_localhost_ports.contains(&port) {
        policy.allowed_localhost_ports.push(port);
        policy_changed = true;
    }
    if !policy.trusted_dev_origins.contains(&origin) {
        policy.trusted_dev_origins.push(origin.clone());
        policy_changed = true;
    }
    if policy_changed {
        policy.updated_at = braid_core::now_ms();
        gateway
            .service()
            .update_policy(&space.space_id, &UpdateBrowserPolicyRequest { policy })
            .await?;
    }

    let token = preview.issue_grant(root, boundary);
    let url = format!("{origin}/preview/{token}/{}", encode_path(&relative));
    Ok(Json(OpenPreviewResponse { url, origin, port }))
}

/// Serve one granted file by token and relative path.
async fn serve_preview(
    State(service): State<Weak<PreviewService>>,
    UrlPath((token, path)): UrlPath<(String, String)>,
) -> Response {
    let Some(service) = service.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some((root, boundary)) = service.grant(&token) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match serve_preview_file(&service, &root, boundary, &path).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

/// Resolve and serve one regular file confined to the grant root.
async fn serve_preview_file(
    service: &PreviewService,
    root: &Path,
    boundary: PreviewBoundary,
    requested: &str,
) -> Result<Response, ApiError> {
    let canonical =
        api_files::confine_target(root, Some(&service.data_dir), boundary, requested).await?;
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|error| boundary.io_error(error))?;
    let canonical = if metadata.is_dir() {
        let index = tokio::fs::canonicalize(canonical.join("index.html"))
            .await
            .map_err(|error| boundary.io_error(error))?;
        api_files::ensure_confined(root, Some(&service.data_dir), boundary, &index).await?;
        index
    } else {
        canonical
    };
    let metadata = tokio::fs::metadata(&canonical)
        .await
        .map_err(|error| boundary.io_error(error))?;
    if !metadata.is_file() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "only a regular file can be previewed",
        ));
    }
    if metadata.len() > PREVIEW_ASSET_CEILING_BYTES {
        return Err(asset_too_large());
    }
    let bytes = tokio::fs::read(&canonical)
        .await
        .map_err(|error| boundary.io_error(error))?;
    if bytes.len() as u64 > PREVIEW_ASSET_CEILING_BYTES {
        return Err(asset_too_large());
    }

    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type_for(&canonical)),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    Ok(response)
}

/// Explicit refusal for one preview asset above the listener ceiling.
fn asset_too_large() -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::PayloadTooLarge,
        format!("preview is limited to {PREVIEW_ASSET_CEILING_BYTES} bytes"),
    )
}

/// Content type announced for one served preview asset.
fn content_type_for(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("html" | "htm") => "text/html",
        Some("xhtml") => "application/xhtml+xml",
        Some("svg") => "image/svg+xml",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("txt" | "md") => "text/plain",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        _ => "application/octet-stream",
    }
}

/// Trim a present identifier and treat an empty value as absent.
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Percent-encode one relative path while keeping `/` separators.
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
