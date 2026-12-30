//! Router assembly, middleware stack, listener lifecycle and the shared HTTP error shape.
//!
//! Static Web HTML responses carry a strict Content-Security-Policy whose `connect-src` lists
//! only this listener and the enabled peer hosts registered with it. The Electron desktop shell
//! serves its own strict static CSP from the `app://braid` protocol handler because its renderer
//! allows arbitrary configured peer origins; tightening that policy requires updating
//! `desktop-host/tests/ipc_and_embedded_host_tests.rs` and the Electron CSP tests.

use braid_core::sync::MutexRecovery;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use axum::Extension;
use axum::Router;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, patch, post};
use braid_core::auth::AuthContext;
use braid_core::error::CoreError;
use braid_protocol::error::ErrorCode;
use braid_protocol::host::HostKind;
use braid_protocol::http::ErrorBody;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use crate::api_agent_team;
use crate::api_archived_session_cleanup;
use crate::api_attachments;
use crate::api_auth;
use crate::api_blobs;
use crate::api_browser;
use crate::api_cli_control;
use crate::api_diagnostics;
use crate::api_extensions;
use crate::api_files;
use crate::api_forge;
use crate::api_fs;
use crate::api_git;
use crate::api_health;
use crate::api_hooks;
use crate::api_hosts;
use crate::api_network_proxy;
use crate::api_plugins;
use crate::api_preview;
use crate::api_projects;
use crate::api_provider_quota;
use crate::api_review_notes;
use crate::api_thread_artifacts;
use crate::api_threads;
use crate::api_usage;
use crate::api_worktree_config;
use crate::api_worktree_resources;
use crate::config::memory_credential_present;
use crate::mcp::{self, BrowserGateway};
use crate::state::ServerState;
use crate::ws_browser;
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
pub struct ApiError {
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

    /// Render a body rejection as the canonical validation failure.
    pub(crate) fn from_json_rejection(rejection: JsonRejection) -> Self {
        Self::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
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

/// Load a project, including the hidden No Project space, or report it missing.
pub(crate) async fn require_project(
    state: &ServerState,
    project_id: &str,
) -> Result<braid_protocol::domain::Project, ApiError> {
    state
        .storage
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))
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
            CoreError::InvalidRequest(message) => {
                Self::bad_request(ErrorCode::InvalidRequest, message)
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

/// Expensive read endpoint a token's rate-limit budget applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum RateLimitClass {
    /// Read-only directory browsing.
    FsList,
    /// Workspace or project file search.
    FileSearch,
    /// Paginated Git diff.
    Diff,
    /// Provider-backed commit-message drafting.
    CommitMessage,
    /// Workspace or project file preview.
    FilePreview,
}

impl RateLimitClass {
    /// Bucket label used in the refusal message and the limiter key.
    fn label(self) -> &'static str {
        match self {
            Self::FsList => "fs/list",
            Self::FileSearch => "files/search",
            Self::Diff => "diff",
            Self::CommitMessage => "commit-message",
            Self::FilePreview => "file preview",
        }
    }

    /// Burst size one token may spend before requests are refused.
    fn capacity(self) -> f64 {
        match self {
            Self::FsList => 30.0,
            Self::FileSearch => 30.0,
            Self::Diff => 30.0,
            Self::CommitMessage => 10.0,
            Self::FilePreview => 60.0,
        }
    }

    /// Sustained request rate one token refills per second.
    fn refill_per_second(self) -> f64 {
        match self {
            Self::FsList => 5.0,
            Self::FileSearch => 2.0,
            Self::Diff => 2.0,
            Self::CommitMessage => 0.25,
            Self::FilePreview => 10.0,
        }
    }
}

/// One token's remaining burst budget for one endpoint class.
struct TokenBucket {
    /// Fractional tokens currently available; one request spends one token.
    available: f64,
    /// Time the bucket was last refilled.
    last_refill: Instant,
}

/// Per-token token-bucket limiter for the expensive read endpoints.
///
/// Each authenticated token (or the ephemeral local device) owns an independent bucket per
/// endpoint class, so a client that hammers one surface cannot exhaust another's budget or slow
/// down a different device. Refill happens lazily when a request arrives.
pub(crate) struct RateLimiter {
    buckets: StdMutex<HashMap<(RateLimitClass, String), TokenBucket>>,
}

impl RateLimiter {
    /// Build an empty limiter; buckets are created on first use.
    pub(crate) fn new() -> Self {
        Self {
            buckets: StdMutex::new(HashMap::new()),
        }
    }

    /// Spend one token from `context`'s bucket for `class`.
    pub(crate) fn check(
        &self,
        class: RateLimitClass,
        context: &AuthContext,
    ) -> Result<(), CoreError> {
        let owner = context
            .token_id
            .clone()
            .unwrap_or_else(|| format!("device:{}", context.device_name));
        let key = (class, owner);
        let now = Instant::now();
        let mut buckets = self.buckets.lock_or_recover();
        let bucket = buckets.entry(key).or_insert_with(|| TokenBucket {
            available: class.capacity(),
            last_refill: now,
        });
        let elapsed = now.saturating_duration_since(bucket.last_refill);
        bucket.available = (bucket.available + elapsed.as_secs_f64() * class.refill_per_second())
            .min(class.capacity());
        bucket.last_refill = now;
        if bucket.available >= 1.0 {
            bucket.available -= 1.0;
            Ok(())
        } else {
            Err(CoreError::RateLimited(format!(
                "too many requests to {}; retry shortly",
                class.label()
            )))
        }
    }
}

/// Build the complete application router for `state`.
pub fn build_router(state: Arc<ServerState>) -> Router {
    let (router, _browser) = build_router_with_browser(state);
    router
}

fn build_router_with_browser(state: Arc<ServerState>) -> (Router, Arc<BrowserGateway>) {
    let gateway = crate::assembly::browser_gateway(&state);
    let protected = Router::new()
        .route("/auth/logout", post(api_auth::logout))
        .route("/auth/tokens", get(api_auth::list_tokens))
        .route("/auth/tokens/{token_id}", delete(api_auth::revoke_token))
        .route("/browser/capabilities", get(api_browser::capabilities))
        .route("/browser/runtime", get(api_browser::runtime_status))
        .route("/browser/runtime/status", get(api_browser::runtime_status))
        .route(
            "/browser/runtime/prepare",
            post(api_browser::prepare_runtime),
        )
        .route(
            "/browser/runtime/install-cft",
            post(api_browser::prepare_runtime),
        )
        .route(
            "/browser/spaces",
            get(api_browser::list_spaces).post(api_browser::create_space),
        )
        .route("/browser/spaces/ensure", post(api_browser::ensure_space))
        .route(
            "/browser/spaces/{space_id}",
            get(api_browser::get_space).delete(api_browser::delete_space),
        )
        .route(
            "/browser/spaces/{space_id}/policy",
            patch(api_browser::update_policy),
        )
        .route(
            "/browser/spaces/{space_id}/identity",
            post(api_browser::update_identity),
        )
        .route(
            "/browser/spaces/{space_id}/cookies/import",
            post(api_browser::import_cookies),
        )
        .route(
            "/browser/spaces/{space_id}/cookies/clear",
            post(api_browser::clear_cookies),
        )
        .route(
            "/browser/spaces/{space_id}/extensions",
            get(api_browser::list_extensions).post(api_browser::load_extension),
        )
        .route(
            "/browser/spaces/{space_id}/extensions/{extension_id}",
            patch(api_browser::toggle_extension).delete(api_browser::remove_extension),
        )
        .route(
            "/browser/spaces/{space_id}/passwords",
            get(api_browser::list_passwords).post(api_browser::save_password),
        )
        .route(
            "/browser/spaces/{space_id}/passwords/{entry_id}",
            delete(api_browser::delete_password),
        )
        .route(
            "/browser/spaces/{space_id}/passwords/{entry_id}/reveal",
            post(api_browser::reveal_password),
        )
        .route(
            "/browser/spaces/{space_id}/local-servers",
            get(api_browser::list_local_servers),
        )
        .route(
            "/browser/spaces/{space_id}/local-servers/allow",
            post(api_browser::allow_local_server),
        )
        .route(
            "/browser/spaces/{space_id}/visits",
            get(api_browser::list_visits),
        )
        .route(
            "/browser/spaces/{space_id}/visits/{visit_id}",
            delete(api_browser::delete_visit),
        )
        .route(
            "/browser/spaces/{space_id}/visits/clear",
            post(api_browser::clear_visits),
        )
        .route(
            "/browser/spaces/{space_id}/visits/restore",
            post(api_browser::restore_visits),
        )
        .route(
            "/browser/sessions",
            get(api_browser::list_sessions).post(api_browser::open_session),
        )
        .route(
            "/browser/sessions/{session_id}",
            delete(api_browser::close_session),
        )
        .route(
            "/browser/sessions/{session_id}/navigate",
            post(api_browser::navigate),
        )
        .route(
            "/browser/sessions/{session_id}/trust-certificate",
            post(api_browser::trust_local_certificate),
        )
        .route(
            "/browser/sessions/{session_id}/back",
            post(api_browser::back),
        )
        .route(
            "/browser/sessions/{session_id}/forward",
            post(api_browser::forward),
        )
        .route(
            "/browser/sessions/{session_id}/reload",
            post(api_browser::reload),
        )
        .route(
            "/browser/sessions/{session_id}/mute",
            post(api_browser::mute),
        )
        .route(
            "/browser/sessions/{session_id}/stop",
            post(api_browser::stop),
        )
        .route(
            "/browser/sessions/{session_id}/find",
            post(api_browser::find_in_page),
        )
        .route(
            "/browser/sessions/{session_id}/zoom",
            post(api_browser::set_zoom),
        )
        .route(
            "/browser/sessions/{session_id}/viewport",
            post(api_browser::set_viewport),
        )
        .route(
            "/browser/sessions/{session_id}/appearance",
            post(api_browser::set_appearance),
        )
        .route(
            "/browser/sessions/{session_id}/history",
            get(api_browser::history_state),
        )
        .route(
            "/browser/sessions/{session_id}/prompts",
            get(api_browser::list_prompts),
        )
        .route(
            "/browser/sessions/{session_id}/prompts/{prompt_id}/respond",
            post(api_browser::respond_prompt),
        )
        .route(
            "/browser/sessions/{session_id}/restore",
            post(api_browser::restore_session),
        )
        .route(
            "/browser/spaces/{space_id}/memory-saver/sweep",
            post(api_browser::sweep_memory_saver),
        )
        .route(
            "/browser/sessions/{session_id}/snapshot",
            post(api_browser::snapshot),
        )
        .route("/browser/sessions/{session_id}/act", post(api_browser::act))
        .route(
            "/browser/sessions/{session_id}/screenshot",
            post(api_browser::screenshot),
        )
        .route(
            "/browser/sessions/{session_id}/grab/hover",
            post(api_browser::grab_hover),
        )
        .route(
            "/browser/sessions/{session_id}/grab",
            post(api_browser::grab_element),
        )
        .route(
            "/browser/sessions/{session_id}/console/clear",
            post(api_browser::clear_console),
        )
        .route(
            "/browser/screenshots/{sha256}",
            get(api_browser::screenshot_blob),
        )
        .route(
            "/browser/sessions/{session_id}/network",
            get(api_browser::network),
        )
        .route(
            "/browser/sessions/{session_id}/lease",
            get(api_browser::lease),
        )
        .route(
            "/browser/sessions/{session_id}/takeover",
            post(api_browser::takeover),
        )
        .route(
            "/browser/sessions/{session_id}/release-control",
            post(api_browser::release_control),
        )
        .route(
            "/browser/sessions/{session_id}/handoff",
            get(api_browser::handoff),
        )
        .route(
            "/browser/sessions/{session_id}/handoff/complete",
            post(api_browser::handoff_complete),
        )
        .route(
            "/browser/sessions/{session_id}/handoff/cancel",
            post(api_browser::handoff_cancel),
        )
        .route(
            "/browser/sessions/{session_id}/handoff/extend",
            post(api_browser::handoff_extend),
        )
        .route(
            "/browser/sessions/{session_id}/open_native_window",
            post(api_browser::open_native_window),
        )
        .route(
            "/browser/sessions/{session_id}/open-native-window",
            post(api_browser::open_native_window),
        )
        .route(
            "/browser/sessions/{session_id}/uploads/stage",
            post(api_browser::stage_upload),
        )
        .route(
            "/browser/sessions/{session_id}/uploads",
            get(api_browser::list_uploads),
        )
        .route(
            "/browser/sessions/{session_id}/uploads/submit",
            post(api_browser::submit_upload),
        )
        .route(
            "/browser/sessions/{session_id}/downloads",
            get(api_browser::downloads),
        )
        .route(
            "/browser/sessions/{session_id}/downloads/{download_id}/cancel",
            post(api_browser::cancel_download),
        )
        .route(
            "/browser/downloads/{download_id}",
            get(api_browser::download),
        )
        .route(
            "/browser/sessions/{session_id}/audit",
            get(api_browser::audit),
        )
        .route("/browser/approvals", get(api_browser::approvals))
        .route(
            "/browser/approvals/{approval_id}/respond",
            post(api_browser::respond_approval),
        )
        .route("/browser/tokens", post(api_browser::mint_token))
        .route("/browser/tokens/mint", post(api_browser::mint_token))
        .route(
            "/browser/subagents",
            get(api_browser::list_subagents).post(api_browser::start_subagent),
        )
        .route(
            "/browser/subagents/{run_id}",
            get(api_browser::get_subagent),
        )
        .route(
            "/browser/subagents/{run_id}/message",
            post(api_browser::message_subagent),
        )
        .route(
            "/browser/subagents/{run_id}/stop",
            post(api_browser::stop_subagent),
        )
        .route("/agent_team/agents", get(api_agent_team::list_agents))
        .route("/agent_team/playbooks", get(api_agent_team::list_playbooks))
        .route(
            "/threads/{thread_id}/agent-team-workers/{worker_id}/diff",
            get(api_agent_team::agent_team_worker_diff),
        )
        .route(
            "/threads/{thread_id}/artifacts",
            get(api_thread_artifacts::list).post(api_thread_artifacts::upsert),
        )
        .route(
            "/threads/{thread_id}/artifacts/{artifact_id}",
            get(api_thread_artifacts::content)
                .patch(api_thread_artifacts::set_pinned)
                .delete(api_thread_artifacts::delete),
        )
        .route("/plugins", get(api_plugins::list))
        .route("/plugins/refresh", post(api_plugins::refresh))
        .route("/plugins/validate", post(api_plugins::validate))
        .route("/plugins/install", post(api_plugins::install))
        .route("/plugins/audit", get(api_plugins::audit))
        .route("/plugins/{key}", delete(api_plugins::uninstall))
        .route("/plugins/{key}/enable", post(api_plugins::enable))
        .route("/plugins/{key}/disable", post(api_plugins::disable))
        .route("/plugins/{key}/update", post(api_plugins::update))
        .route("/plugins/{key}/rollback", post(api_plugins::rollback))
        .route(
            "/plugins/{key}/settings",
            get(api_plugins::get_settings).put(api_plugins::update_settings),
        )
        .route(
            "/plugins/{key}/panels/{panel_id}/render",
            post(api_plugins::render_panel),
        )
        .route(
            "/plugins/{key}/panels/{panel_id}/action",
            post(api_plugins::panel_action),
        )
        .route(
            "/plugins/{key}/commands/{command_id}",
            post(api_plugins::invoke_command),
        )
        .route(
            "/projects",
            get(api_projects::list_projects).post(api_projects::create_project),
        )
        .route(
            "/no-project",
            get(api_projects::get_no_project).post(api_projects::create_no_project),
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
        .route(
            "/projects/{project_id}/repository",
            get(api_git::project_repository),
        )
        .route(
            "/projects/{project_id}/branches",
            get(api_git::project_branches),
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
            "/cli-control",
            get(api_cli_control::get_cli_control).patch(api_cli_control::update_cli_control),
        )
        .route(
            "/network-proxy",
            get(api_network_proxy::get_network_proxy)
                .patch(api_network_proxy::update_network_proxy),
        )
        .route(
            "/braid-skill",
            get(api_cli_control::get_braid_skill).post(api_cli_control::install_braid_skill),
        )
        .route(
            "/worktree-resources",
            get(api_worktree_resources::list_worktree_resources),
        )
        .route(
            "/worktree-cleanup-rules",
            get(api_worktree_resources::get_worktree_cleanup_rules)
                .patch(api_worktree_resources::update_worktree_cleanup_rules),
        )
        .route(
            "/archived-session-cleanup-rules",
            get(api_archived_session_cleanup::get_archived_session_cleanup_rules)
                .patch(api_archived_session_cleanup::update_archived_session_cleanup_rules),
        )
        .route(
            "/archived-sessions/cleanup-expired",
            post(api_archived_session_cleanup::cleanup_expired_archived_sessions),
        )
        .route(
            "/archived-sessions/{thread_id}/cleanup",
            post(api_archived_session_cleanup::cleanup_archived_session),
        )
        .route(
            "/workspaces/{workspace_id}/review-notes",
            get(api_review_notes::list_review_notes),
        )
        .route(
            "/projects/{project_id}/worktree-config",
            get(api_worktree_config::get_worktree_config)
                .put(api_worktree_config::update_worktree_config)
                .patch(api_worktree_config::update_worktree_config),
        )
        .route(
            "/projects/{project_id}/pull-requests",
            get(api_forge::pull_requests),
        )
        .route(
            "/projects/{project_id}/pull-requests/{number}/prereview",
            post(api_forge::prereview),
        )
        .route(
            "/projects/{project_id}/pull-requests/{number}/merge",
            post(api_forge::merge_pull_request),
        )
        .route("/projects/{project_id}/issues", get(api_forge::issues))
        .route(
            "/projects/{project_id}/issues/{number}/research",
            post(api_forge::research),
        )
        .route("/threads/search", get(api_threads::search))
        .route(
            "/background-tasks/running",
            get(api_threads::list_running_background_tasks),
        )
        .route(
            "/agent-team-workers",
            get(api_threads::list_agent_team_workers),
        )
        .route("/usage", get(api_usage::usage))
        .route(
            "/hooks",
            get(api_hooks::get_hooks).put(api_hooks::update_hooks),
        )
        .route("/hooks/reload", post(api_hooks::reload_hooks))
        .route(
            "/provider-quotas",
            get(api_provider_quota::get_provider_quotas),
        )
        .route(
            "/provider-quotas/refresh",
            post(api_provider_quota::refresh_provider_quotas),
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
        .route("/workspaces/{workspace_id}/file", get(api_files::preview))
        .route(
            "/workspaces/{workspace_id}/push",
            get(api_git::push_preview),
        )
        .route(
            "/workspaces/{workspace_id}/files/search",
            get(api_files::search),
        )
        .route(
            "/projects/{project_id}/file",
            get(api_files::preview_project),
        )
        .route("/previews", post(api_preview::open))
        .route(
            "/projects/{project_id}/files/search",
            get(api_files::search_project),
        )
        .route(
            "/projects/{project_id}/agent-extensions",
            get(api_extensions::list),
        )
        .route("/projects/defaults", get(api_projects::project_defaults))
        .route("/projects/init", post(api_projects::init_project))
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
        // A peer credential is handed out only to an explicit `POST` from a Bearer caller; the
        // route deliberately has no read method and the handler refuses a browser session.
        .route(
            "/hosts/{host_id}/credentials",
            post(api_hosts::host_credentials),
        )
        .route("/fs/list", get(api_fs::list))
        .route("/fs/file", get(api_files::preview_absolute))
        .route("/diagnostics", get(api_diagnostics::export))
        .route("/recent-threads", get(api_projects::list_recent_threads))
        .route(
            "/archived-threads",
            get(api_projects::list_archived_threads),
        )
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

    let rate_limiter = Arc::new(RateLimiter::new());
    let mut router = limited
        .merge(Router::new().nest("/api", uploads))
        .route("/ws/rpc", get(ws_rpc::handler))
        .route("/ws/pty/{session_id}", get(ws_pty::handler))
        .route("/ws/browser/{session_id}", get(ws_browser::handler))
        .route("/mcp", post(mcp::handler))
        .with_state(state.clone())
        .layer(Extension(Arc::clone(&gateway)));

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
            .route("/mcp", any(unmatched_api))
            .route("/mcp/{*rest}", any(unmatched_api))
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
            .route("/mcp", any(unmatched_api))
            .route("/mcp/{*rest}", any(unmatched_api))
            .fallback(embedded_asset)
            .with_state(state.clone());
        router = router.fallback_service(static_router);
    }

    let router = router
        .layer(Extension(rate_limiter))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            static_security_headers,
        ))
        .layer(CompressionLayer::new())
        .layer(cors_layer(state.clone()))
        .layer(TraceLayer::new_for_http());
    (router, gateway)
}

/// Whether `path` is served by the static web fallback rather than the API or WebSocket surface.
fn is_static_path(path: &str) -> bool {
    !(path == "/api"
        || path.starts_with("/api/")
        || path == "/ws"
        || path.starts_with("/ws/")
        || path == "/mcp"
        || path.starts_with("/mcp/"))
}

/// Attach the strict static-web Content-Security-Policy to every hosted HTML response.
///
/// Only static HTML documents need the policy: file previews keep their own `sandbox` CSP and API
/// responses are not documents. The header is built per response so a newly registered or disabled
/// peer is reflected without rebuilding the router.
async fn static_security_headers(
    State(state): State<Arc<ServerState>>,
    request: Request,
    next: middleware::Next,
) -> Response {
    let static_request = is_static_path(request.uri().path());
    let response = next.run(request).await;
    if !static_request {
        return response;
    }
    let is_html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().starts_with("text/html"));
    if !is_html {
        return response;
    }
    let mut response = response;
    if let Ok(value) = HeaderValue::from_str(&static_content_security_policy(&state).await) {
        response
            .headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, value);
    }
    response
}

/// Build the Content-Security-Policy for one static HTML response.
///
/// `connect-src` stays same-origin plus the HTTP and WebSocket origins of every enabled peer host
/// registered with this listener, so the workbench can reach federated hosts without a wildcard.
async fn static_content_security_policy(state: &ServerState) -> String {
    let mut connect_sources = vec!["'self'".to_owned()];
    if let Some(registry) = state.host_registry.as_ref() {
        match registry.list().await {
            Ok(hosts) => {
                for host in hosts.into_iter().filter(|host| host.enabled) {
                    if let Some((http_origin, ws_origin)) = peer_csp_origins(&host.base_url)
                        && !connect_sources.contains(&http_origin)
                    {
                        connect_sources.push(http_origin);
                        if !connect_sources.contains(&ws_origin) {
                            connect_sources.push(ws_origin);
                        }
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, "peer hosts could not be listed for the static CSP");
            }
        }
    }
    format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: blob:; font-src 'self' data:; connect-src {}; \
         object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
        connect_sources.join(" ")
    )
}

/// Derive the CSP source expressions for one validated peer base URL.
///
/// Returns the HTTP origin and its matching WebSocket origin so browser fetches and the peer RPC
/// socket are both allowed. A value with injection characters or a non-http scheme is skipped.
fn peer_csp_origins(base_url: &str) -> Option<(String, String)> {
    let (scheme, rest) = base_url.split_once("://")?;
    let authority = rest.split('/').next()?;
    if authority.is_empty()
        || authority.contains('@')
        || authority.chars().any(|character| {
            character.is_control() || character.is_whitespace() || character == ';'
        })
    {
        return None;
    }
    let (http_scheme, ws_scheme) = if scheme.eq_ignore_ascii_case("http") {
        ("http", "ws")
    } else if scheme.eq_ignore_ascii_case("https") {
        ("https", "wss")
    } else {
        return None;
    };
    Some((
        format!("{http_scheme}://{authority}"),
        format!("{ws_scheme}://{authority}"),
    ))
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
    if path == "/api"
        || path.starts_with("/api/")
        || path == "/ws"
        || path.starts_with("/ws/")
        || path == "/mcp"
        || path.starts_with("/mcp/")
    {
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
    browser: Option<Arc<BrowserGateway>>,
    state: Arc<ServerState>,
}

impl ServerHandle {
    /// Address the listener actually bound, including the resolved ephemeral port.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stop serving, release the listener and reclaim every managed browser process.
    ///
    /// Calling it again is a no-op apart from an idempotent browser shutdown check.
    pub async fn shutdown(&self) {
        {
            let mut slot = self.task.lock().await;
            if let Some(task) = slot.take() {
                task.abort();
                let _ = task.await;
            }
        }
        if let Some(browser) = &self.browser {
            browser.shutdown().await;
            braid_adapters::acp::browser_mcp::clear_provider();
        }
        self.state.shutdown_preview().await;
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
    let (router, browser) = build_router_with_browser(state.clone());
    browser.set_base_url(format!("http://{addr}"));
    let task = tokio::spawn(async move {
        let service = router.into_make_service_with_connect_info::<SocketAddr>();
        if let Err(error) = axum::serve(listener, service).await {
            tracing::error!(%error, "server stopped serving");
        }
    });
    Ok(ServerHandle {
        addr,
        task: Mutex::new(Some(task)),
        browser: Some(browser),
        state,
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

/// One browser `Origin` reduced to the fields the listener compares.
pub(crate) struct BrowserOrigin<'a> {
    /// Host component exactly as written, brackets included for an IPv6 literal.
    host: &'a str,
    /// Explicit port, when the origin carries one.
    port: Option<u16>,
    /// Whether the scheme is `https`.
    https: bool,
    /// Whether the scheme is one the same-origin fallback may compare: `http` or `https`.
    web: bool,
}

/// Parse a browser `Origin` header strictly as `scheme://authority`.
///
/// A browser sends exactly that shape, so a path, query, fragment, userinfo, whitespace or control
/// character is a malformed value that must never be compared against the allowlist or the request
/// authority. Any well-formed scheme is accepted here because the desktop webview uses a custom
/// one; only the same-origin fallback additionally requires an `http` or `https` scheme.
pub(crate) fn parse_origin(value: &str) -> Option<BrowserOrigin<'_>> {
    let (scheme, authority) = value.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return None;
    }
    if authority.is_empty()
        || authority.chars().any(|character| {
            character.is_control()
                || character.is_whitespace()
                || matches!(character, '/' | '?' | '#' | '@')
        })
    {
        return None;
    }
    let (host, port) = split_host_port(authority)?;
    if host.is_empty() {
        return None;
    }
    Some(BrowserOrigin {
        host,
        port,
        https: scheme.eq_ignore_ascii_case("https"),
        web: scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"),
    })
}

impl BrowserOrigin<'_> {
    /// Port the origin addresses, using the scheme's standard port when it omits one.
    fn effective_port(&self) -> Option<u16> {
        self.port.or(if self.https {
            Some(443)
        } else if self.web {
            Some(80)
        } else {
            None
        })
    }
}

/// Whether the origin's scheme is `https`.
pub(crate) fn origin_is_https(value: &str) -> bool {
    parse_origin(value).is_some_and(|origin| origin.https)
}

/// Split `host[:port]`, returning the host exactly as written and the port when present.
fn split_host_port(value: &str) -> Option<(&str, Option<u16>)> {
    if value.starts_with('[') {
        let end = value.find(']')?;
        let host = &value[..=end];
        let tail = &value[end + 1..];
        if tail.is_empty() {
            return Some((host, None));
        }
        let port = tail.strip_prefix(':')?;
        return Some((host, Some(parse_port(port)?)));
    }
    match value.split_once(':') {
        Some((host, port)) => Some((host, Some(parse_port(port)?))),
        None => Some((value, None)),
    }
}

/// Parse a decimal port, refusing an empty, non-numeric or zero value.
fn parse_port(value: &str) -> Option<u16> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u16>().ok().filter(|port| *port > 0)
}

/// Whether the authority names the machine this listener runs on.
fn is_loopback_authority(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Whether a TLS-terminating proxy reported an `https` client connection.
fn forwarded_https(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("https"))
}

/// Whether `origin` may reach this listener on behalf of a request carrying `headers`.
///
/// An operator-supplied allowlist is authoritative: on the embedded host a non-empty list admits
/// exactly its own entries, because a page served from the same authority is still another
/// application. A headless host, or any host without a list, falls back to the request authority,
/// which is compared as host plus effective port so an implicit `:443`/`:80` still matches. A
/// loopback listener additionally requires a loopback authority to defeat DNS rebinding, and a
/// plaintext origin is refused behind a reported TLS proxy.
pub(crate) fn origin_accepted(
    state: &ServerState,
    headers: &axum::http::HeaderMap,
    origin: &str,
) -> bool {
    let Some(parsed) = parse_origin(origin) else {
        return false;
    };
    if state
        .config
        .allowed_origins
        .iter()
        .any(|allowed| allowed == origin)
    {
        return true;
    }
    if state.config.host_kind == HostKind::LocalEmbedded && !state.config.allowed_origins.is_empty()
    {
        return false;
    }
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Some((host_name, host_port)) = split_host_port(host) else {
        return false;
    };
    if host_name.is_empty() {
        return false;
    }
    if state.config.bind.ip().is_loopback() && !is_loopback_authority(host_name) {
        return false;
    }
    if parsed.web && !parsed.https && forwarded_https(headers) {
        return false;
    }
    let Some(origin_port) = parsed.effective_port() else {
        return false;
    };
    host_name.eq_ignore_ascii_case(parsed.host)
        && host_port.or(if parsed.https {
            Some(443)
        } else if parsed.web {
            Some(80)
        } else {
            None
        }) == Some(origin_port)
}

/// Browser CORS policy: the same accepted origins as the WebSocket, with credentials.
///
/// The predicate consults the shared policy for every request, so a listener never mirrors an
/// origin it would refuse on an upgrade and an empty configuration can never widen the surface
/// into a wildcard.
fn cors_layer(state: Arc<ServerState>) -> CorsLayer {
    CorsLayer::new()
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
        ])
        .allow_credentials(true)
        .allow_origin(AllowOrigin::predicate(move |origin, parts| {
            origin
                .to_str()
                .ok()
                .is_some_and(|origin| origin_accepted(&state, &parts.headers, origin))
        }))
}

#[cfg(test)]
mod rate_limit_and_csp_tests {
    use super::*;

    fn context(token_id: Option<&str>) -> AuthContext {
        AuthContext {
            token_id: token_id.map(str::to_owned),
            device_name: "test-device".to_owned(),
        }
    }

    #[test]
    fn token_bucket_exhausts_per_token_and_per_endpoint_class() {
        let limiter = RateLimiter::new();
        let first = context(Some("token-a"));
        let second = context(Some("token-b"));
        let burst = RateLimitClass::FsList.capacity() as usize;

        for attempt in 0..burst {
            assert!(
                limiter.check(RateLimitClass::FsList, &first).is_ok(),
                "request {attempt} inside the burst must pass"
            );
        }
        assert!(
            matches!(
                limiter.check(RateLimitClass::FsList, &first),
                Err(CoreError::RateLimited(_))
            ),
            "the request past the burst must be rate limited"
        );
        assert!(
            limiter.check(RateLimitClass::FsList, &second).is_ok(),
            "another token must have its own bucket"
        );
        assert!(
            limiter.check(RateLimitClass::FilePreview, &first).is_ok(),
            "another endpoint class must have its own bucket"
        );
        assert!(
            limiter
                .check(RateLimitClass::CommitMessage, &context(None))
                .is_ok(),
            "the ephemeral local device still gets a bucket"
        );
    }

    #[test]
    fn peer_csp_origins_pairs_http_and_ws_and_rejects_unsafe_values() {
        assert_eq!(
            peer_csp_origins("https://peer.example:8443/api"),
            Some((
                "https://peer.example:8443".to_owned(),
                "wss://peer.example:8443".to_owned()
            ))
        );
        assert_eq!(
            peer_csp_origins("http://127.0.0.1:9301/"),
            Some((
                "http://127.0.0.1:9301".to_owned(),
                "ws://127.0.0.1:9301".to_owned()
            ))
        );
        assert_eq!(peer_csp_origins("ftp://peer.example"), None);
        assert_eq!(peer_csp_origins("https://peer.example;script-src *"), None);
        assert_eq!(peer_csp_origins("https://user@peer.example"), None);
    }
}
