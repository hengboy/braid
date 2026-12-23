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
use braid_core::runtime::RuntimeHandle;
use braid_protocol::browser::UpdateBrowserPolicyRequest;
use braid_protocol::domain::BackgroundTaskStatus;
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

/// How often expired grants are swept even without a preview request.
const PREVIEW_SWEEP_INTERVAL: Duration = Duration::from_secs(30);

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
    /// Runtime handle used to converge host-service tasks of ended grants.
    runtime: RuntimeHandle,
    /// In-memory capability grants keyed by unguessable token.
    grants: Mutex<GrantTable>,
    /// Listener task aborted on shutdown.
    task: Mutex<Option<JoinHandle<()>>>,
    /// Periodic expired-grant sweeper aborted on shutdown.
    sweep: Mutex<Option<JoinHandle<()>>>,
}

impl PreviewService {
    /// Bind `127.0.0.1:0` and start serving preview grants.
    pub(crate) async fn start(data_dir: &Path, runtime: RuntimeHandle) -> io::Result<Arc<Self>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let service = Arc::new(Self {
            port,
            origin: format!("http://127.0.0.1:{port}"),
            data_dir: data_dir.to_path_buf(),
            runtime,
            grants: Mutex::new(GrantTable::default()),
            task: Mutex::new(None),
            sweep: Mutex::new(None),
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
        let sweep_service = Arc::downgrade(&service);
        let sweep = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(PREVIEW_SWEEP_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let Some(service) = sweep_service.upgrade() else {
                    break;
                };
                let expired = service.purge_expired_tasks();
                service
                    .finish_tasks(expired, BackgroundTaskStatus::Completed)
                    .await;
            }
        });
        *service
            .sweep
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(sweep);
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

    /// Issue one random grant rooted at the canonical `root`, returning its token and the task
    /// ids of expired or evicted grants that ended with this issuance.
    fn issue_grant(
        &self,
        root: PathBuf,
        boundary: PreviewBoundary,
        task_id: Option<String>,
    ) -> (String, Vec<String>) {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .issue(root, boundary, task_id)
    }

    /// Attach the host-service task id to a live grant so its end converges the task.
    fn attach_grant_task(&self, token: &str, task_id: String) {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .attach_task(token, task_id);
    }

    /// Revoke one grant whose host-service task could not be registered.
    fn revoke_grant(&self, token: &str) {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .revoke(token);
    }

    /// Converge ended grants' host-service tasks, logging rather than propagating failures.
    async fn finish_tasks(&self, task_ids: Vec<String>, status: BackgroundTaskStatus) {
        for task_id in task_ids {
            if let Err(error) = self
                .runtime
                .finish_host_service_task(task_id.clone(), status)
                .await
            {
                tracing::warn!(%error, task_id = %task_id, "host preview task could not be finished");
            }
        }
    }

    /// Drop expired grants and return the host-service task ids they carried.
    fn purge_expired_tasks(&self) -> Vec<String> {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .purge_expired(Instant::now())
    }

    /// Take every live grant's host-service task id for shutdown convergence.
    fn take_all_grant_tasks(&self) -> Vec<String> {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take_all_task_ids()
    }

    /// Stop serving and release the listener.
    pub(crate) async fn shutdown(&self) {
        // End every preview task before stopping the listener and sweeper, so no task stays
        // running after the host stopped serving its preview.
        let pending = self.take_all_grant_tasks();
        self.finish_tasks(pending, BackgroundTaskStatus::Cancelled)
            .await;
        let sweep = self
            .sweep
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(sweep) = sweep {
            sweep.abort();
            let _ = sweep.await;
        }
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

    /// Look up a live grant's canonical root, boundary and ended task ids.
    fn grant(&self, token: &str) -> (Option<(PathBuf, PreviewBoundary)>, Vec<String>) {
        self.grants
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .lookup(token)
    }
}

impl Drop for PreviewService {
    fn drop(&mut self) {
        let sweep = self
            .sweep
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(sweep) = sweep {
            sweep.abort();
        }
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
    /// Host-service task registered for this grant, when the preview belongs to a thread.
    task_id: Option<String>,
}

/// Bounded in-memory grant table ordered oldest first.
#[derive(Default)]
struct GrantTable {
    grants: HashMap<String, Grant>,
    order: VecDeque<String>,
}

impl GrantTable {
    /// Create a random grant, evicting expired entries and then the oldest live grant past the cap.
    ///
    /// Returns the new token and the task ids of every expired or evicted grant.
    fn issue(
        &mut self,
        root: PathBuf,
        boundary: PreviewBoundary,
        task_id: Option<String>,
    ) -> (String, Vec<String>) {
        let now = Instant::now();
        let mut finished = self.purge_expired(now);
        while self.grants.len() >= MAX_PREVIEW_GRANTS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(grant) = self.grants.remove(&oldest)
                && let Some(task_id) = grant.task_id
            {
                finished.push(task_id);
            }
        }
        let token = TokenService::generate_token();
        self.order.push_back(token.clone());
        self.grants.insert(
            token.clone(),
            Grant {
                root,
                boundary,
                expires_at: now + PREVIEW_GRANT_TTL,
                task_id,
            },
        );
        (token, finished)
    }

    /// Attach the host-service task id to a live grant.
    fn attach_task(&mut self, token: &str, task_id: String) {
        if let Some(grant) = self.grants.get_mut(token) {
            grant.task_id = Some(task_id);
        }
    }

    /// Remove one grant and drop its order entry.
    fn revoke(&mut self, token: &str) {
        self.grants.remove(token);
        self.order.retain(|candidate| candidate != token);
    }

    /// Look up a live grant, refusing missing and expired tokens alike.
    ///
    /// Returns the found grant and the task ids of grants that expired during the lookup.
    fn lookup(&mut self, token: &str) -> (Option<(PathBuf, PreviewBoundary)>, Vec<String>) {
        let finished = self.purge_expired(Instant::now());
        let found = self
            .grants
            .get(token)
            .map(|grant| (grant.root.clone(), grant.boundary));
        (found, finished)
    }

    /// Take every live grant's host-service task id without removing the grants.
    fn take_all_task_ids(&mut self) -> Vec<String> {
        self.grants
            .values_mut()
            .filter_map(|grant| grant.task_id.take())
            .collect()
    }

    /// Drop expired grants and their order entries, returning their task ids.
    fn purge_expired(&mut self, now: Instant) -> Vec<String> {
        let mut finished = Vec::new();
        self.grants.retain(|_, grant| {
            if grant.expires_at <= now {
                if let Some(task_id) = grant.task_id.take() {
                    finished.push(task_id);
                }
                false
            } else {
                true
            }
        });
        let grants = &self.grants;
        self.order.retain(|token| grants.contains_key(token));
        finished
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
    let thread_id = non_empty(request.thread_id.as_deref());
    if let Some(thread_id) = thread_id {
        let thread = state
            .storage
            .get_thread(thread_id)
            .await?
            .ok_or_else(|| ApiError::not_found("thread not found"))?;
        if thread.project_id != project_id {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "thread does not belong to the requested project",
            ));
        }
        if let Some(workspace_id) = workspace_id
            && thread.workspace_id != workspace_id
        {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "thread does not belong to the requested workspace",
            ));
        }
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

    let (token, ended_tasks) = preview.issue_grant(root, boundary, None);
    preview
        .finish_tasks(ended_tasks, BackgroundTaskStatus::Completed)
        .await;
    if let Some(thread_id) = thread_id {
        let title = Path::new(&request.path)
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(request.path.trim())
            .to_owned();
        match state
            .runtime
            .register_host_service_task(thread_id.to_owned(), title, origin.clone())
            .await
        {
            Ok(task) => preview.attach_grant_task(&token, task.task_id),
            Err(error) => {
                preview.revoke_grant(&token);
                return Err(ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    format!("preview task could not be registered: {error}"),
                ));
            }
        }
    }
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
    let (grant, ended_tasks) = service.grant(&token);
    service
        .finish_tasks(ended_tasks, BackgroundTaskStatus::Completed)
        .await;
    let Some((root, boundary)) = grant else {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from("/tmp/preview-root")
    }

    #[test]
    fn purge_expired_returns_task_ids_of_expired_grants() {
        let mut table = GrantTable::default();
        let (expired, _) = table.issue(root(), PreviewBoundary::Workspace, Some("task-old".into()));
        let (live, _) = table.issue(root(), PreviewBoundary::Workspace, Some("task-live".into()));
        table.grants.get_mut(&expired).expect("grant").expires_at =
            Instant::now() - Duration::from_secs(1);

        let finished = table.purge_expired(Instant::now());
        assert_eq!(finished, vec!["task-old".to_owned()]);
        assert!(!table.grants.contains_key(&expired));
        assert!(!table.order.contains(&expired));
        assert!(table.grants.contains_key(&live));
    }

    #[test]
    fn eviction_past_cap_returns_evicted_task_ids() {
        let mut table = GrantTable::default();
        for index in 0..MAX_PREVIEW_GRANTS {
            let task_id = (index == 0).then(|| "task-evicted".to_owned());
            table.issue(root(), PreviewBoundary::Project, task_id);
        }
        let (_, finished) = table.issue(root(), PreviewBoundary::Project, Some("task-new".into()));
        assert_eq!(finished, vec!["task-evicted".to_owned()]);
        assert_eq!(table.grants.len(), MAX_PREVIEW_GRANTS);
    }

    #[test]
    fn lookup_returns_tasks_expired_during_the_lookup() {
        let mut table = GrantTable::default();
        let (expired, _) = table.issue(root(), PreviewBoundary::Project, Some("task-a".into()));
        table.grants.get_mut(&expired).expect("grant").expires_at =
            Instant::now() - Duration::from_secs(1);

        let (found, finished) = table.lookup(&expired);
        assert!(found.is_none());
        assert_eq!(finished, vec!["task-a".to_owned()]);
    }

    #[test]
    fn attach_revoke_and_take_task_ids_keep_grants_consistent() {
        let mut table = GrantTable::default();
        let (token, finished) = table.issue(root(), PreviewBoundary::Project, None);
        assert!(finished.is_empty());
        table.attach_task(&token, "task-1".into());
        assert_eq!(table.take_all_task_ids(), vec!["task-1".to_owned()]);
        assert!(table.take_all_task_ids().is_empty());
        assert!(table.grants.contains_key(&token));

        table.revoke(&token);
        assert!(!table.grants.contains_key(&token));
        assert!(table.order.is_empty());
    }
}
