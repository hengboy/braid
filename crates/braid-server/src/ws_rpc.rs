//! JSON-RPC control channel with Origin and RFC 6455 subprotocol authentication.
//!
//! The handshake verifies the browser Origin and a token carried in `Sec-WebSocket-Protocol`
//! (or a same-origin session cookie), then echoes only `braid.v1`. Every accepted socket serves
//! `session.hello`, `thread.subscribe` and the runtime command methods, and fans committed and
//! transient events out as flat `braid.event` frames.

use braid_core::sync::MutexRecovery;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::Response;
use braid_core::error::CoreError;
use braid_core::now_ms;
use braid_core::runtime::event_bus::{GlobalSubscription, Subscription, thread_stream_id};
use braid_protocol::domain::ServerEvent;
use braid_protocol::host::{HostCapabilities, HostDescriptor};
use braid_protocol::rpc::{
    AgentSessionCandidate, AgentSessionPreviewMessage, AgentSessionProjectCandidate,
    AgentSessionsHistoryAdoptParams, AgentSessionsHistoryAdoptResult,
    AgentSessionsHistoryScanResult, AgentSessionsImportParams, AgentSessionsImportResult,
    AgentSessionsScanResult, Command, CommandEnvelope, CommandStatus, EventEnvelope,
    GlobalSubscribeResult, HelloParams, HelloResult, PongResult, ProviderRefreshResult,
    ProviderUpdateCheckResult, ProviderUpdateStartParams, ProviderUpdateStatusParams,
    RpcErrorObject, RpcErrorResponse, RpcId, RpcRequest, RpcSuccess, ThreadSubscribeParams,
    ThreadSubscribeResult,
};
use braid_protocol::{MIN_COMPATIBLE_PROTOCOL, PROTOCOL_VERSION, WS_SUBPROTOCOL};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};
use tokio::task::JoinHandle;
use tracing::Instrument;

use crate::api_auth::session_cookie;
use crate::router::origin_accepted;
use crate::state::ServerState;

/// Capacity of the per-connection outbound frame queue.
const OUTBOUND_CAPACITY: usize = 512;
/// Largest committed-event window one `thread.subscribe` replays.
///
/// The snapshot already carries the authoritative turns, subagents, hot state and activities, so a
/// long thread answers with its newest events instead of its whole history.
const MAX_WS_REPLAY_EVENTS: usize = 256;
/// Smallest turn window a client-supplied `thread.subscribe` limit is clamped to.
const MIN_SUBSCRIBE_TURNS: u32 = 20;
/// Largest turn window a client-supplied `thread.subscribe` limit is clamped to.
const MAX_SUBSCRIBE_TURNS: u32 = 200;
/// Coalescing window applied to live events so one burst costs one wakeup and one write.
const LIVE_COALESCE: std::time::Duration = std::time::Duration::from_millis(10);
/// Upper bound on subprotocol tokens one handshake may request.
const MAX_WS_SUBPROTOCOLS: usize = 8;
/// Rejected `Origin` handshakes tolerated for one key before a cooldown starts.
const ORIGIN_FAILURE_LIMIT: u32 = 5;
/// Window in milliseconds during which consecutive `Origin` failures accumulate.
const ORIGIN_FAILURE_WINDOW_MS: i64 = 60_000;
/// First cooldown after too many rejected `Origin` handshakes, in milliseconds.
const ORIGIN_COOLDOWN_BASE_MS: i64 = 30_000;
/// Upper bound of one `Origin` failure cooldown, in milliseconds.
const ORIGIN_COOLDOWN_MAX_MS: i64 = 300_000;
/// Maximum distinct keys retained by the in-memory `Origin` failure throttle.
const ORIGIN_THROTTLE_CAPACITY: usize = 512;
/// Largest number of project paths one agent history import request may select.
const MAX_AGENT_SESSION_IMPORT_PATHS: usize = 100;
/// Largest accepted `source:session_id` key for one session adoption request.
const MAX_AGENT_SESSION_ADOPT_KEY_LEN: usize = 512;

static COMMAND_SEQ: AtomicU64 = AtomicU64::new(0);
static ORIGIN_THROTTLE: LazyLock<Mutex<OriginFailureThrottle>> =
    LazyLock::new(|| Mutex::new(OriginFailureThrottle::default()));

/// Per-key failure window backing the WebSocket `Origin` throttle.
#[derive(Default)]
struct OriginFailureThrottle {
    failures: HashMap<String, OriginFailure>,
}

/// Consecutive rejected `Origin` handshakes and their cooldown for one key.
#[derive(Default)]
struct OriginFailure {
    consecutive: u32,
    last_failure_ms: i64,
    blocked_until_ms: i64,
}

impl OriginFailureThrottle {
    fn blocked(&self, key: &str, now_ms: i64) -> bool {
        self.failures
            .get(key)
            .is_some_and(|failure| failure.blocked_until_ms > now_ms)
    }

    fn record_failure(&mut self, key: String, now_ms: i64) {
        self.prune(now_ms);
        let failure = self.failures.entry(key).or_default();
        if now_ms.saturating_sub(failure.last_failure_ms) > ORIGIN_FAILURE_WINDOW_MS {
            failure.consecutive = 0;
            failure.blocked_until_ms = 0;
        }
        failure.consecutive = failure.consecutive.saturating_add(1);
        failure.last_failure_ms = now_ms;
        if failure.consecutive >= ORIGIN_FAILURE_LIMIT {
            let exponent = (failure.consecutive - ORIGIN_FAILURE_LIMIT).min(4);
            let delay = ORIGIN_COOLDOWN_BASE_MS
                .saturating_mul(1_i64 << exponent)
                .min(ORIGIN_COOLDOWN_MAX_MS);
            failure.blocked_until_ms = now_ms.saturating_add(delay);
        }
    }

    fn reset(&mut self, key: &str) {
        self.failures.remove(key);
    }

    /// Keep the failure map bounded even when a caller rotates origins.
    fn prune(&mut self, now_ms: i64) {
        if self.failures.len() < ORIGIN_THROTTLE_CAPACITY {
            return;
        }
        self.failures.retain(|_, failure| {
            failure.blocked_until_ms > now_ms
                || now_ms.saturating_sub(failure.last_failure_ms) <= ORIGIN_FAILURE_WINDOW_MS
        });
        if self.failures.len() >= ORIGIN_THROTTLE_CAPACITY
            && let Some(oldest) = self
                .failures
                .iter()
                .min_by_key(|(_, failure)| failure.last_failure_ms)
                .map(|(key, _)| key.clone())
        {
            self.failures.remove(&oldest);
        }
    }
}

/// The protocol-relevant facts one handshake presents before credential verification.
struct ProtocolSelection {
    has_v1: bool,
    auth_tokens: Vec<String>,
}

/// Total subprotocol tokens presented across all `Sec-WebSocket-Protocol` headers.
///
/// Axum exposes the requested protocols as a deduplicated set, so the raw header is counted too;
/// repeated tokens must still spend the handshake budget.
fn requested_subprotocol_count(headers: &HeaderMap) -> usize {
    headers
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .map(|value| {
            value
                .to_str()
                .map_or(MAX_WS_SUBPROTOCOLS + 1, |text| text.split(',').count())
        })
        .sum()
}

/// Whether the request may present at most [`MAX_WS_SUBPROTOCOLS`] tokens containing `braid.v1`.
fn select_protocols(protocols: &[String]) -> Result<ProtocolSelection, StatusCode> {
    if protocols.len() > MAX_WS_SUBPROTOCOLS {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let has_v1 = protocols.iter().any(|protocol| protocol == WS_SUBPROTOCOL);
    let auth_tokens = protocols
        .iter()
        .filter_map(|protocol| protocol.strip_prefix("auth."))
        // The credential is an RFC 6455 subprotocol token, so anything outside the token charset
        // is malformed before it can reach the verifier.
        .filter(|token| valid_token_charset(token))
        .map(str::to_owned)
        .collect();
    Ok(ProtocolSelection {
        has_v1,
        auth_tokens,
    })
}

/// Verify protocol credentials in order, stopping at the first accepted token.
async fn authenticate_protocols<F, Fut>(
    protocols: &[String],
    verify: F,
) -> Result<(bool, bool), StatusCode>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let selection = select_protocols(protocols)?;
    for token in selection.auth_tokens {
        if verify(token).await {
            return Ok((selection.has_v1, true));
        }
    }
    Ok((selection.has_v1, false))
}

/// Whether an `Origin` value names a loopback authority.
fn origin_is_loopback(origin: &str) -> bool {
    let Some((_, authority)) = origin.split_once("://") else {
        return false;
    };
    let authority = authority.split('/').next().unwrap_or(authority);
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether a rejected `Origin` on this listener should consume throttle budget.
fn origin_throttle_applies(state: &ServerState, origin: Option<&str>) -> bool {
    !state.config.bind.ip().is_loopback()
        || origin.is_some_and(|origin| !origin_is_loopback(origin))
}

fn origin_throttle_key(state: &ServerState, origin: Option<&str>) -> String {
    format!(
        "{}|{}",
        state.config.bind,
        origin.unwrap_or("<missing-origin>")
    )
}

fn origin_throttle_blocked(key: &str, now_ms: i64) -> bool {
    ORIGIN_THROTTLE.lock_or_recover().blocked(key, now_ms)
}

fn origin_throttle_failure(key: String, now_ms: i64) {
    ORIGIN_THROTTLE
        .lock_or_recover()
        .record_failure(key, now_ms);
}

fn origin_throttle_reset(key: &str) {
    ORIGIN_THROTTLE.lock_or_recover().reset(key);
}

/// Commands whose success payload is the tagged result document itself.
///
/// Queue, workspace, checkpoint and Quick Action commands answer with a domain DTO rather than a
/// receipt envelope, so the transport returns that document directly and reports a rejection as an
/// error frame that names the wire code.
const RESULT_DTO_METHODS: &[&str] = &[
    "queued_turn_edit",
    "queued_turn_reorder",
    "queued_turn_promote_to_steer",
    "workspace_merge",
    "workspace_clean",
    "workspace_finish",
    "workspace_commit",
    "workspace_push",
    "workspace_reopen",
    "workspace_dismiss_merge_conflict",
    "checkpoint_restore",
    "checkpoint_undo_restore",
    "quick_action_run",
    "action_approval_respond",
    "thread_fork",
    "thread_isolate",
    "subagent_history",
    "subagent_steer",
    "subagent_cancel",
    "review_note_create",
    "review_note_update",
    "review_note_delete",
    "agent_team_agent_list",
    "agent_team_agent_upsert",
    "agent_team_agent_reset",
    "agent_team_agent_delete",
    "agent_team_agent_preview_prompt",
    "agent_team_worker_spawn",
    "agent_team_worker_history",
    "agent_team_worker_turns",
    "agent_team_worker_steer",
    "agent_team_worker_followup",
    "agent_team_worker_cancel",
    "agent_team_worker_retry",
    "agent_team_worker_handoff",
    "agent_team_worktree_merge",
    "agent_team_worktree_discard",
    "agent_team_policy_update",
    "thread_artifact_list",
    "thread_artifact_upsert",
    "thread_artifact_save_document",
    "thread_artifact_set_pinned",
    "thread_artifact_delete",
    "agent_team_playbook_list",
    "agent_team_playbook_run_list",
    "agent_team_playbook_run_start",
    "agent_team_playbook_run_advance",
    "agent_team_playbook_run_cancel",
    "thread_promote_to_orchestrator",
    "thread_set_team_mode",
    "agent_team_worker_reply_decision",
    "agent_team_worker_list_events",
];

/// One JSON-RPC frame pushing a server event to a subscribed client.
///
/// `hook_event_id` is omitted when the event carries no notifiable observation identity, so older
/// frames and non-notification events stay byte-compatible.
#[derive(serde::Serialize)]
struct EventFrame<'a> {
    jsonrpc: &'static str,
    method: &'static str,
    seq: i64,
    stream_id: &'a str,
    event: &'a ServerEvent,
    #[serde(skip_serializing_if = "Option::is_none")]
    hook_event_id: Option<&'a str>,
}

pub(crate) async fn handler(
    mut ws: WebSocketUpgrade,
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Response, StatusCode> {
    authenticate_upgrade(&state, &mut ws, &headers, &uri).await?;
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state)))
}

/// Enforce the shared WebSocket handshake rules and select the `braid.v1` subprotocol.
///
/// Every WebSocket endpoint applies the same Origin allowlist, query rejection and dual credential
/// check, so a browser cannot exploit a weaker upgrade path beside the control channel.
pub(crate) async fn authenticate_upgrade(
    state: &Arc<ServerState>,
    ws: &mut WebSocketUpgrade,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<(), StatusCode> {
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    if requested_subprotocol_count(headers) > MAX_WS_SUBPROTOCOLS {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let protocols: Vec<String> = ws
        .requested_protocols()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();

    let (has_v1, token_authenticated) = authenticate_protocols(&protocols, |token| {
        let state = Arc::clone(state);
        async move { matches!(state.tokens.verify(&token).await, Ok(Some(_))) }
    })
    .await?;
    // The cookie authenticates a browser this listener already serves. A cross-origin upgrade is
    // refused as 403 by the Origin check below even when it carries a valid session cookie, so a
    // foreign page never learns whether that cookie would have been accepted.
    let cookie_authenticated = !token_authenticated
        && match session_cookie(headers) {
            Some(token) => matches!(state.tokens.verify(token).await, Ok(Some(_))),
            None => false,
        };

    // An unauthenticated caller learns nothing about the Origin policy, so the credential check
    // answers first and the Origin check only decides between an accepted and a refused upgrade.
    if !has_v1 || !(token_authenticated || cookie_authenticated) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let now = now_ms();
    match headers.get(header::ORIGIN) {
        Some(origin) => {
            let raw = origin.to_str().ok();
            let throttled = origin_throttle_applies(state, raw);
            let key = origin_throttle_key(state, raw);
            if throttled && origin_throttle_blocked(&key, now) {
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            let accepted = raw.is_some_and(|origin| origin_accepted(state, headers, origin));
            if !accepted {
                if throttled {
                    origin_throttle_failure(key, now);
                }
                return Err(StatusCode::FORBIDDEN);
            }
            origin_throttle_reset(&key);
        }
        // No browser can omit `Origin`, so only a non-browser token client may upgrade without
        // one. A session cookie presented by an unknown page must never be trusted here.
        None if cookie_authenticated && !token_authenticated => {
            let throttled = origin_throttle_applies(state, None);
            let key = origin_throttle_key(state, None);
            if throttled && origin_throttle_blocked(&key, now) {
                return Err(StatusCode::TOO_MANY_REQUESTS);
            }
            if throttled {
                origin_throttle_failure(key, now);
            }
            return Err(StatusCode::FORBIDDEN);
        }
        None => {}
    }

    ws.set_selected_protocol(HeaderValue::from_static(WS_SUBPROTOCOL));
    Ok(())
}

async fn handle_socket(socket: WebSocket, state: Arc<ServerState>) {
    let (mut sink, mut stream) = socket.split();
    let (out, mut out_rx) = mpsc::channel::<String>(OUTBOUND_CAPACITY);
    let writer = tokio::spawn(async move {
        while let Some(text) = out_rx.recv().await {
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
            braid_core::metrics::global().record_ws_frame_out();
        }
        let _ = sink.close().await;
    });

    let session_id = state.next_session_id();
    let gate = Arc::new(AsyncMutex::new(()));
    let ready = ready_frame(&host_descriptor(&state), &session_id);
    let _ = out.send(ready).await;
    // The thread forwarder is replaced on every `thread.subscribe`; the global forwarder is opened
    // once and keeps running beside it until the socket closes.
    let mut subscriptions = ConnectionSubscriptions::default();

    while let Some(message) = stream.next().await {
        let Ok(message) = message else { break };
        match message {
            Message::Text(text) => {
                if let Ok(request) = serde_json::from_str::<RpcRequest>(text.as_str()) {
                    handle_request(
                        &state,
                        &session_id,
                        request,
                        &out,
                        &mut subscriptions,
                        &gate,
                    )
                    .await;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    subscriptions.abort_all();
    drop(out);
    let _ = writer.await;
}

/// Forwarder tasks owned by one accepted control socket.
#[derive(Default)]
struct ConnectionSubscriptions {
    thread: Option<JoinHandle<()>>,
    global: Option<JoinHandle<()>>,
}

impl ConnectionSubscriptions {
    fn abort_all(&mut self) {
        if let Some(task) = self.thread.take() {
            task.abort();
        }
        if let Some(task) = self.global.take() {
            task.abort();
        }
    }
}

async fn handle_request(
    state: &Arc<ServerState>,
    session_id: &str,
    request: RpcRequest,
    out: &mpsc::Sender<String>,
    subscriptions: &mut ConnectionSubscriptions,
    gate: &Arc<AsyncMutex<()>>,
) {
    let RpcRequest {
        id, method, params, ..
    } = request;

    match method.as_str() {
        "session.hello" | "session_hello" => {
            let Ok(params) = serde_json::from_value::<HelloParams>(params) else {
                send(out, error_frame(id, -32602, "invalid hello parameters")).await;
                return;
            };
            if params.protocol_version < MIN_COMPATIBLE_PROTOCOL
                || params.min_compatible_protocol > PROTOCOL_VERSION
            {
                send(
                    out,
                    error_frame(
                        id,
                        -32600,
                        format!(
                            "incompatible protocol range: client {}-{}, host {}-{}",
                            params.protocol_version,
                            params.min_compatible_protocol,
                            MIN_COMPATIBLE_PROTOCOL,
                            PROTOCOL_VERSION
                        ),
                    ),
                )
                .await;
                return;
            }
            let result = HelloResult {
                host: host_descriptor(state),
                session_id: session_id.to_owned(),
            };
            send(out, success(id, json!(result))).await;
        }
        "thread.subscribe" | "thread_subscribe" => {
            let Ok(params) = serde_json::from_value::<ThreadSubscribeParams>(params) else {
                send(out, error_frame(id, -32602, "invalid subscribe parameters")).await;
                return;
            };
            match open_subscription(state, params).await {
                Ok(opened) => {
                    let OpenedSubscription {
                        result,
                        subscription: mut live,
                        thread_id,
                    } = opened;
                    let _guard = gate.lock().await;
                    if let Some(previous) = subscriptions.thread.take() {
                        previous.abort();
                    }
                    send(out, success(id, json!(result))).await;
                    for envelope in &live.replay {
                        send(out, commit_frame(envelope)).await;
                    }
                    // The snapshot is refreshed immediately before live forwarding starts, so every
                    // delta already buffered is reflected here and then filtered from the live
                    // queue; the client sees each delta once without any settling delay.
                    if let Some(snapshot) = state
                        .runtime
                        .bus()
                        .hot_snapshot(&thread_id)
                        .or_else(|| live.hot.clone())
                    {
                        live.hot = Some(snapshot.clone());
                        let event = ServerEvent::TurnHotSnapshot {
                            thread_id: thread_id.clone(),
                            snapshot,
                        };
                        send(
                            out,
                            event_frame(0, &thread_stream_id(&thread_id), &event, None),
                        )
                        .await;
                    }
                    subscriptions.thread = Some(spawn_forwarder(
                        out.clone(),
                        live,
                        thread_id,
                        gate.clone(),
                        state.config.ws_delta_coalesce_ms,
                    ));
                }
                Err(error) => send(out, error_frame(id, -32000, error.to_string())).await,
            }
        }
        "global.subscribe" | "global_subscribe" => {
            match state
                .runtime
                .bus()
                .open_global_subscription(&state.storage)
                .await
            {
                Ok(global) => {
                    let result = GlobalSubscribeResult {
                        pending_approvals: global.pending_approvals.clone(),
                        pending_action_approvals: global.pending_action_approvals.clone(),
                        auth_required_threads: global.auth_required_threads.clone(),
                        pending_browser_approvals: Vec::new(),
                    };
                    let _guard = gate.lock().await;
                    if let Some(previous) = subscriptions.global.take() {
                        previous.abort();
                    }
                    send(out, success(id, json!(result))).await;
                    // Summary events keep arriving on their own forwarder, so a later
                    // `thread.subscribe` only replaces the thread forwarder.
                    subscriptions.global = Some(spawn_global_forwarder(
                        out.clone(),
                        global,
                        host_stream_id(&state.identity.host_id),
                        gate.clone(),
                    ));
                }
                Err(error) => send(out, error_frame(id, -32000, error.to_string())).await,
            }
        }
        "session.ping" | "session_ping" => {
            let result = PongResult {
                server_time: now_ms(),
            };
            send(out, success(id, json!(result))).await;
        }
        // Provider discovery runs off the serialized runtime command path, so the control channel
        // answers it from the registry directly. This is the explicit picker refresh, so an
        // installed provider with a degraded catalog may start its managed server on demand; the
        // refresh runs off this socket's request loop so later commands are not queued behind it.
        "provider_refresh" => {
            let providers = Arc::clone(&state.providers);
            let out = out.clone();
            tokio::spawn(async move {
                let result = ProviderRefreshResult {
                    providers: providers.refresh_on_demand().await,
                };
                send(&out, success(id, json!(result))).await;
            });
        }
        // Provider update maintenance also answers directly: a check can wait on the network and a
        // job poll must never serialize behind a running turn command. The check itself runs off
        // this socket's request loop so later commands on the same connection are not queued
        // behind its network lookups.
        "provider_update_check" | "provider.update_check" => {
            let Some(maintenance) = state.provider_maintenance.as_ref().map(Arc::clone) else {
                send(
                    out,
                    error_frame(id, -32601, "provider maintenance is unavailable"),
                )
                .await;
                return;
            };
            let out = out.clone();
            tokio::spawn(async move {
                let result = ProviderUpdateCheckResult {
                    providers: maintenance.check().await,
                };
                send(&out, success(id, json!(result))).await;
            });
        }
        "provider_update_start" | "provider.update_start" => {
            let Some(maintenance) = state.provider_maintenance.as_deref() else {
                send(
                    out,
                    error_frame(id, -32601, "provider maintenance is unavailable"),
                )
                .await;
                return;
            };
            let Ok(params) = serde_json::from_value::<ProviderUpdateStartParams>(params) else {
                send(
                    out,
                    error_frame(id, -32602, "invalid provider update parameters"),
                )
                .await;
                return;
            };
            let result = maintenance
                .start(&params.provider_id, &params.command_digest)
                .await;
            send(out, success(id, json!(result))).await;
        }
        // Agent history discovery and import run off the serialized runtime command path and off
        // this socket's request loop, because scanning and file reads touch the local filesystem.
        "agent_sessions_scan" | "agent.sessions_scan" => {
            let state = Arc::clone(state);
            let out = out.clone();
            tokio::spawn(async move {
                let frame = match agent_sessions_scan_result(&state).await {
                    Ok(result) => success(id, json!(result)),
                    Err(error) => error_frame(id, -32000, error),
                };
                send(&out, frame).await;
            });
        }
        "agent_sessions_import" | "agent.sessions_import" => {
            let Ok(params) = serde_json::from_value::<AgentSessionsImportParams>(params) else {
                send(
                    out,
                    error_frame(id, -32602, "invalid agent sessions import parameters"),
                )
                .await;
                return;
            };
            if params.paths.is_empty() || params.paths.len() > MAX_AGENT_SESSION_IMPORT_PATHS {
                send(
                    out,
                    error_frame(id, -32602, "invalid agent sessions import parameters"),
                )
                .await;
                return;
            }
            let state = Arc::clone(state);
            let out = out.clone();
            tokio::spawn(async move {
                let frame = match agent_sessions_import_result(&state, params.paths).await {
                    Ok(result) => success(id, json!(result)),
                    Err(error) => error_frame(id, -32000, error),
                };
                send(&out, frame).await;
            });
        }
        "agent_sessions_history_scan" | "agent.sessions_history_scan" => {
            let state = Arc::clone(state);
            let out = out.clone();
            tokio::spawn(async move {
                let frame = match agent_sessions_history_scan_result(&state).await {
                    Ok(result) => success(id, json!(result)),
                    Err(error) => error_frame(id, -32000, error),
                };
                send(&out, frame).await;
            });
        }
        "agent_sessions_history_adopt" | "agent.sessions_history_adopt" => {
            let Ok(params) = serde_json::from_value::<AgentSessionsHistoryAdoptParams>(params)
            else {
                send(
                    out,
                    error_frame(id, -32602, "invalid agent session adopt parameters"),
                )
                .await;
                return;
            };
            let key = params.key.trim();
            if key.is_empty() || key.len() > MAX_AGENT_SESSION_ADOPT_KEY_LEN {
                send(
                    out,
                    error_frame(id, -32602, "invalid agent session adopt parameters"),
                )
                .await;
                return;
            }
            let key = key.to_owned();
            let state = Arc::clone(state);
            let out = out.clone();
            tokio::spawn(async move {
                let frame = match agent_sessions_history_adopt_result(&state, key).await {
                    Ok(result) => success(id, json!(result)),
                    Err(error) => error_frame(id, -32000, error),
                };
                send(&out, frame).await;
            });
        }
        "provider_update_status" | "provider.update_status" => {
            let Some(maintenance) = state.provider_maintenance.as_deref() else {
                send(
                    out,
                    error_frame(id, -32601, "provider maintenance is unavailable"),
                )
                .await;
                return;
            };
            let Ok(params) = serde_json::from_value::<ProviderUpdateStatusParams>(params) else {
                send(
                    out,
                    error_frame(id, -32602, "invalid provider update parameters"),
                )
                .await;
                return;
            };
            match maintenance.status(&params.job_id).await {
                Some(job) => send(out, success(id, json!(job))).await,
                None => {
                    send(out, error_frame(id, -32000, "unknown provider update job")).await;
                }
            }
        }
        _ => {
            // A retry must be recognisable as the same command, so a client-supplied id wins over
            // a transport-generated one and travels with the command into the runtime.
            let client_command_id = params
                .get("command_id")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            let normalized = method.replace('.', "_");
            let Some(command) = command_from(&normalized, params) else {
                send(out, error_frame(id, -32601, "method not found")).await;
                return;
            };
            let result_dto = RESULT_DTO_METHODS.contains(&normalized.as_str());
            if let Command::MessageSubmit(params) = &command
                && !attachments_belong_to_thread(
                    state,
                    &params.thread_id,
                    &params.message.attachments,
                )
                .await
            {
                // An attachment is private to the thread it was uploaded for; the transport
                // refuses a cross-thread reference before it can start or steer a turn.
                send(
                    out,
                    error_frame(
                        id,
                        -32000,
                        "validation_failed: attachment does not belong to this thread",
                    ),
                )
                .await;
                return;
            }
            let command_id = client_command_id.unwrap_or_else(next_command_id);
            let span = tracing::info_span!("rpc_command", correlation_id = %command_id);
            let envelope = CommandEnvelope {
                command_id,
                command,
            };
            let _guard = gate.lock().await;
            let frame = match state.runtime.submit(envelope).instrument(span).await {
                Ok(response) if result_dto => match response.status {
                    // These commands answer with their own tagged result document, so a client
                    // reads the DTO directly instead of unwrapping the receipt envelope.
                    CommandStatus::Accepted | CommandStatus::AlreadyAccepted => {
                        success(id, response.data)
                    }
                    _ => rejected_frame(id, response.error),
                },
                Ok(response) => success(id, json!(response)),
                Err(error) => error_frame(id, -32000, error.to_string()),
            };
            send(out, frame).await;
        }
    }
}

async fn agent_sessions_scan_result(
    state: &ServerState,
) -> Result<AgentSessionsScanResult, String> {
    let projects = state
        .storage
        .list_projects()
        .await
        .map_err(|error| error.to_string())?;
    let known_projects: Vec<(String, String)> = projects
        .into_iter()
        .map(|project| (project.project_id, project.root_path))
        .collect();
    let home = state.home_dir.clone();
    tokio::task::spawn_blocking(move || {
        let scan = braid_adapters::agent_sessions::scan_agent_sessions(&home);
        let candidates = scan
            .candidates
            .into_iter()
            .map(|candidate| {
                let project_id = known_projects
                    .iter()
                    .find(|(_, root_path)| paths_match(root_path, &candidate.path))
                    .map(|(project_id, _)| project_id.clone());
                let already_imported = project_id.is_some();
                AgentSessionProjectCandidate {
                    path: candidate.path,
                    title: candidate.title,
                    project_id,
                    sources: candidate.sources,
                    thread_count: candidate.thread_count,
                    last_active_at: candidate.last_active_at,
                    already_imported,
                    repo: candidate.repo,
                }
            })
            .collect();
        AgentSessionsScanResult {
            candidates,
            truncated: scan.truncated,
        }
    })
    .await
    .map_err(|error| format!("agent session scan task failed: {error}"))
}

async fn agent_sessions_import_result(
    state: &ServerState,
    paths: Vec<String>,
) -> Result<AgentSessionsImportResult, String> {
    let home = state.home_dir.clone();
    let requested = paths;
    let selected = tokio::task::spawn_blocking(move || {
        let scan = braid_adapters::agent_sessions::scan_agent_sessions(&home);
        let mut selected = Vec::new();
        for candidate in scan.candidates {
            let requested_match = requested
                .iter()
                .any(|path| paths_match(path, &candidate.path));
            if !requested_match {
                continue;
            }
            if selected.iter().any(
                |existing: &braid_adapters::agent_sessions::AgentSessionProject| {
                    existing.path == candidate.path
                },
            ) {
                continue;
            }
            selected.push(candidate);
        }
        selected
    })
    .await
    .map_err(|error| format!("agent session scan task failed: {error}"))?;

    let mut projects: Vec<braid_protocol::domain::Project> = Vec::new();
    let mut imported_threads = 0u32;
    let mut skipped_threads = 0u32;
    for candidate in selected {
        let home = state.home_dir.clone();
        let candidate_path = candidate.path.clone();
        let sources = candidate.sources.clone();
        let read = tokio::task::spawn_blocking(move || {
            braid_adapters::agent_sessions::read_agent_sessions(
                &home,
                Path::new(&candidate_path),
                &sources,
            )
        })
        .await
        .map_err(|error| format!("agent session read task failed: {error}"))?;
        let outcome = state
            .storage
            .import_agent_history_project(&candidate.title, &candidate.path, "main", &read.sessions)
            .await
            .map_err(|error| error.to_string())?;
        if !projects
            .iter()
            .any(|project| project.project_id == outcome.project.project_id)
        {
            projects.push(outcome.project);
        }
        imported_threads = imported_threads.saturating_add(outcome.imported_threads);
        skipped_threads = skipped_threads
            .saturating_add(outcome.skipped_threads)
            .saturating_add(read.skipped_sessions);
    }
    let imported_projects = u32::try_from(projects.len()).unwrap_or(u32::MAX);
    Ok(AgentSessionsImportResult {
        projects,
        imported_projects,
        imported_threads,
        skipped_threads,
    })
}

/// Remember one persisted thread's provider session for the agent-history projection.
async fn remember_known_session(
    state: &ServerState,
    known: &mut HashMap<(String, String), (String, String, u32, i64)>,
    thread: &braid_protocol::domain::Thread,
    project_id: &str,
) -> Result<(), String> {
    let Some(session_id) = thread
        .provider_session_id
        .as_deref()
        .map(str::trim)
        .filter(|session_id| !session_id.is_empty())
    else {
        return Ok(());
    };
    let turns = state
        .storage
        .list_turns(&thread.thread_id)
        .await
        .map_err(|error| error.to_string())?;
    let turn_count = u32::try_from(turns.len()).unwrap_or(u32::MAX);
    known.insert(
        (thread.provider.clone(), session_id.to_owned()),
        (
            thread.thread_id.clone(),
            project_id.to_owned(),
            turn_count,
            thread.updated_at,
        ),
    );
    Ok(())
}

/// Scan local agent histories for individual sessions and annotate each with its Braid thread.
async fn agent_sessions_history_scan_result(
    state: &ServerState,
) -> Result<AgentSessionsHistoryScanResult, String> {
    let projects = state
        .storage
        .list_projects()
        .await
        .map_err(|error| error.to_string())?;
    let mut known: HashMap<(String, String), (String, String, u32, i64)> = HashMap::new();
    for project in projects {
        let threads = state
            .storage
            .list_threads(&project.project_id)
            .await
            .map_err(|error| error.to_string())?;
        for thread in threads {
            remember_known_session(state, &mut known, &thread, &project.project_id).await?;
        }
    }
    let archived_threads = state
        .storage
        .list_archived_threads()
        .await
        .map_err(|error| error.to_string())?;
    for thread in archived_threads {
        remember_known_session(state, &mut known, &thread, &thread.project_id).await?;
    }
    let home = state.home_dir.clone();
    tokio::task::spawn_blocking(move || {
        let scan = braid_adapters::agent_sessions::scan_agent_history_sessions(&home);
        let sessions = scan
            .sessions
            .into_iter()
            .map(|candidate| {
                let known_entry =
                    known.get(&(candidate.source.clone(), candidate.session_id.clone()));
                let project_id = known_entry.map(|(_, project_id, _, _)| project_id.clone());
                let thread_id = known_entry.map(|(thread_id, _, _, _)| thread_id.clone());
                let already_imported = known_entry.is_some();
                let new_turns = known_entry
                    .map(|(_, _, turn_count, thread_updated_at)| {
                        let diff = candidate.message_count.saturating_sub(*turn_count);
                        if diff > 0 {
                            diff
                        } else if candidate.updated_at.unwrap_or(0) > *thread_updated_at {
                            1
                        } else {
                            0
                        }
                    })
                    .unwrap_or(0);
                AgentSessionCandidate {
                    key: candidate.key,
                    source: candidate.source,
                    session_id: candidate.session_id,
                    title: candidate.title,
                    cwd: candidate.cwd,
                    branch: candidate.branch,
                    model: candidate.model,
                    message_count: candidate.message_count,
                    subagent_count: candidate.subagent_count,
                    updated_at: candidate.updated_at,
                    file_path: candidate.file_path,
                    resume_command: candidate.resume_command,
                    preview_messages: candidate
                        .preview_messages
                        .into_iter()
                        .map(|message| AgentSessionPreviewMessage {
                            role: message.role,
                            text: message.text,
                        })
                        .collect(),
                    first_prompt: candidate.first_prompt,
                    resumable: candidate.resumable,
                    project_id,
                    thread_id,
                    already_imported,
                    new_turns,
                }
            })
            .collect();
        AgentSessionsHistoryScanResult {
            sessions,
            truncated: scan.truncated,
        }
    })
    .await
    .map_err(|error| format!("agent session scan task failed: {error}"))
}

/// Adopt one discovered local agent session as a Braid thread, backfilling new turns.
async fn agent_sessions_history_adopt_result(
    state: &ServerState,
    key: String,
) -> Result<AgentSessionsHistoryAdoptResult, String> {
    let Some((source, session_id)) = key.split_once(':') else {
        return Err(format!("transcriptNotFound: invalid session key {key}"));
    };
    let source = source.trim();
    let session_id = session_id.trim();
    if source.is_empty() || session_id.is_empty() {
        return Err(format!("transcriptNotFound: invalid session key {key}"));
    }
    let source_owned = source.to_owned();
    let session_owned = session_id.to_owned();

    let home = state.home_dir.clone();
    let lookup_source = source_owned.clone();
    let lookup_session = session_owned.clone();
    let cwd = tokio::task::spawn_blocking(move || {
        let scan = braid_adapters::agent_sessions::scan_agent_history_sessions(&home);
        scan.sessions
            .into_iter()
            .find(|candidate| {
                candidate.source == lookup_source && candidate.session_id == lookup_session
            })
            .map(|candidate| candidate.cwd)
    })
    .await
    .map_err(|error| format!("agent session scan task failed: {error}"))?;
    let Some(cwd) = cwd else {
        return Err("transcriptNotFound: session not found in local history".to_owned());
    };

    let home = state.home_dir.clone();
    let read_source = source_owned.clone();
    let read_session_id = session_owned.clone();
    let read = tokio::task::spawn_blocking(move || {
        braid_adapters::agent_sessions::read_agent_history_session(
            &home,
            &read_source,
            &read_session_id,
        )
    })
    .await
    .map_err(|error| format!("agent session read task failed: {error}"))??;

    let default_model = state
        .providers
        .summaries()
        .into_iter()
        .find(|summary| summary.provider_id == source_owned)
        .and_then(|summary| {
            summary
                .models
                .into_iter()
                .find(|model| !model.model_id.trim().is_empty())
        })
        .map(|model| model.model_id.trim().to_owned());
    let outcome = state
        .storage
        .import_agent_history_session(
            &read.session,
            &cwd,
            read.branch.as_deref(),
            default_model.as_deref(),
        )
        .await
        .map_err(|error| error.to_string())?;
    Ok(AgentSessionsHistoryAdoptResult {
        project: outcome.project,
        thread_id: outcome.thread_id,
        created_thread: outcome.created_thread,
        added_turns: outcome.added_turns,
        total_turns: outcome.total_turns,
    })
}

/// Compare two filesystem paths by exact text or by canonical form when both resolve.
fn paths_match(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Snapshot and replay state prepared for one `thread.subscribe` request.
struct OpenedSubscription {
    result: ThreadSubscribeResult,
    subscription: Subscription,
    thread_id: String,
}

async fn open_subscription(
    state: &ServerState,
    params: ThreadSubscribeParams,
) -> Result<OpenedSubscription, CoreError> {
    let _subscribe_timer = braid_core::metrics::global().time_subscribe();
    let turn_limit = params
        .limit
        .map(|limit| limit.clamp(MIN_SUBSCRIBE_TURNS, MAX_SUBSCRIBE_TURNS));
    let (live, snapshot) = state
        .runtime
        .bus()
        .open_subscription_bounded_snapshot(
            &state.storage,
            &params.thread_id,
            params.last_seq,
            MAX_WS_REPLAY_EVENTS,
            params.last_seq == 0,
            turn_limit,
        )
        .await?;
    let mut approvals = snapshot.approvals;
    for approval in &live.approvals {
        if !approvals
            .iter()
            .any(|known| known.approval_id == approval.approval_id)
        {
            approvals.push(approval.clone());
        }
    }
    approvals.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.approval_id.cmp(&right.approval_id))
    });
    let result = ThreadSubscribeResult {
        thread: snapshot.thread,
        turns: snapshot.turns,
        queued_turns: snapshot.queued_turns,
        approvals,
        committed_seq: live.committed_seq,
        hot: live.hot.clone(),
        action_approvals: snapshot.action_approvals,
        attachments: snapshot.attachments,
        subagents: snapshot.subagents,
        activities: snapshot.activities,
        background_tasks: snapshot.background_tasks,
        replay_truncated: live.replay_truncated,
        turns_truncated: snapshot.turns_truncated,
        oldest_turn_ordinal: snapshot.oldest_turn_ordinal,
        agent_team_workers: snapshot.agent_team_workers,
        agent_team_policy: snapshot.agent_team_policy,
        agent_team_playbook_runs: snapshot.agent_team_playbook_runs,
        thread_artifacts: snapshot.thread_artifacts,
    };
    // The hidden "No Project" space runs in a shared scratch root, so its threads never attach a
    // workspace watcher for that root.
    if !snapshot.hidden_project
        && let Some(workspace) = snapshot.workspace
        && let Err(error) = state
            .ports
            .watcher
            .watch(
                &workspace.workspace_id,
                std::path::Path::new(&workspace.worktree_path),
            )
            .await
    {
        tracing::debug!(%error, workspace_id = %workspace.workspace_id, "attaching a workspace watcher failed");
    }
    Ok(OpenedSubscription {
        result,
        subscription: live,
        thread_id: params.thread_id,
    })
}

/// Forward live frames for one subscription until the socket or the subscription closes.
///
/// Received frames are held for a short window and then written as one burst, which keeps an event
/// storm from turning into one task wakeup per token while preserving order. Consecutive
/// `text_delta` or `reasoning_delta` frames for the same thread, turn, kind and segment merge into
/// one frame carrying the newest `delta_seq`; a different segment, kind or any non-delta event
/// flushes the held delta before it is written. A window of `0` disables delta coalescing.
fn spawn_forwarder(
    out: mpsc::Sender<String>,
    mut subscription: Subscription,
    thread_id: String,
    gate: Arc<AsyncMutex<()>>,
    delta_coalesce_ms: u64,
) -> JoinHandle<()> {
    let delta_coalesce = std::time::Duration::from_millis(delta_coalesce_ms);
    tokio::spawn(async move {
        loop {
            let mut pending = Vec::new();
            let mut lagged = false;
            match subscription.rx.recv().await {
                Ok(envelope) => pending.push(envelope),
                Err(broadcast::error::RecvError::Lagged(_)) => lagged = true,
                Err(broadcast::error::RecvError::Closed) => break,
            }
            // The first output delta of a turn (delta_seq 1) and any non-delta event are written
            // without waiting for the coalescing window; only later deltas wait to batch.
            let wait_for_batch = pending.first().is_some_and(|envelope| {
                matches!(
                    &envelope.event,
                    ServerEvent::TextDelta { delta_seq, .. }
                        | ServerEvent::ReasoningDelta { delta_seq, .. }
                        if *delta_seq > 1
                )
            });
            if !delta_coalesce.is_zero() && wait_for_batch {
                tokio::time::sleep(delta_coalesce).await;
            }
            loop {
                match subscription.rx.try_recv() {
                    Ok(envelope) => pending.push(envelope),
                    Err(broadcast::error::TryRecvError::Empty) => break,
                    Err(broadcast::error::TryRecvError::Lagged(_)) => lagged = true,
                    Err(broadcast::error::TryRecvError::Closed) => break,
                }
            }
            if lagged {
                let event = ServerEvent::ThreadResyncRequired {
                    thread_id: thread_id.clone(),
                };
                let frame = event_frame(0, &thread_stream_id(&thread_id), &event, None);
                if send_gated(&gate, &out, frame).await.is_err() {
                    break;
                }
            }
            let mut failed = false;
            if delta_coalesce_ms == 0 {
                for envelope in pending {
                    if !subscription.should_deliver(&envelope) {
                        continue;
                    }
                    if send_gated(&gate, &out, commit_frame(&envelope))
                        .await
                        .is_err()
                    {
                        failed = true;
                        break;
                    }
                }
            } else {
                let mut held: Option<EventEnvelope> = None;
                let mut merged = 0usize;
                for envelope in pending {
                    if !subscription.should_deliver(&envelope) {
                        continue;
                    }
                    if let Some(last) = held.as_mut()
                        && merge_consecutive_delta(last, &envelope)
                    {
                        merged += 1;
                        continue;
                    }
                    if let Some(last) = held.take()
                        && send_gated(&gate, &out, commit_frame(&last)).await.is_err()
                    {
                        failed = true;
                        break;
                    }
                    held = Some(envelope);
                }
                if !failed
                    && let Some(last) = held.take()
                    && send_gated(&gate, &out, commit_frame(&last)).await.is_err()
                {
                    failed = true;
                }
                if merged > 0 {
                    let metrics = braid_core::metrics::global();
                    for _ in 0..merged {
                        metrics.record_delta_frame_merged();
                    }
                }
            }
            if failed {
                break;
            }
        }
    })
}

/// Fold `next` into `target` when both are consecutive deltas for the same thread, turn, kind and
/// segment, keeping the concatenated text and the newest `delta_seq`.
fn merge_consecutive_delta(target: &mut EventEnvelope, next: &EventEnvelope) -> bool {
    if target.stream_id != next.stream_id {
        return false;
    }
    match (&mut target.event, &next.event) {
        (
            ServerEvent::TextDelta {
                thread_id: target_thread,
                turn_id: target_turn,
                delta_seq: target_seq,
                text: target_text,
                segment_id: target_segment,
            },
            ServerEvent::TextDelta {
                thread_id,
                turn_id,
                delta_seq,
                text,
                segment_id,
            },
        ) if target_thread == thread_id
            && target_turn == turn_id
            && target_segment == segment_id =>
        {
            target_text.push_str(text);
            *target_seq = *delta_seq;
            true
        }
        (
            ServerEvent::ReasoningDelta {
                thread_id: target_thread,
                turn_id: target_turn,
                delta_seq: target_seq,
                text: target_text,
                segment_id: target_segment,
            },
            ServerEvent::ReasoningDelta {
                thread_id,
                turn_id,
                delta_seq,
                text,
                segment_id,
            },
        ) if target_thread == thread_id
            && target_turn == turn_id
            && target_segment == segment_id =>
        {
            target_text.push_str(text);
            *target_seq = *delta_seq;
            true
        }
        _ => false,
    }
}

/// Stream carrying host-wide frames such as registry changes.
fn host_stream_id(host_id: &str) -> String {
    format!("host:{host_id}")
}

/// Forward the host-wide summary stream until the socket or the subscription closes.
///
/// The receiver is drained in short bursts like the thread forwarder, and each delivered frame is
/// gated so a command response always precedes the events it caused.
fn spawn_global_forwarder(
    out: mpsc::Sender<String>,
    mut subscription: GlobalSubscription,
    host_stream: String,
    gate: Arc<AsyncMutex<()>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let first = match subscription.rx.recv().await {
                Ok(envelope) => Some(envelope),
                Err(broadcast::error::RecvError::Lagged(_)) => None,
                Err(broadcast::error::RecvError::Closed) => break,
            };
            let mut pending: Vec<EventEnvelope> = first.into_iter().collect();
            tokio::time::sleep(LIVE_COALESCE).await;
            loop {
                match subscription.rx.try_recv() {
                    Ok(envelope) => pending.push(envelope),
                    Err(broadcast::error::TryRecvError::Empty) => break,
                    Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(broadcast::error::TryRecvError::Closed) => break,
                }
            }
            let mut failed = false;
            for envelope in pending {
                if !subscription.should_deliver(&envelope) {
                    continue;
                }
                if send_gated(&gate, &out, global_frame(&envelope, &host_stream))
                    .await
                    .is_err()
                {
                    failed = true;
                    break;
                }
            }
            if failed {
                break;
            }
        }
    })
}

/// Render one host-wide summary frame.
///
/// A committed summary keeps its sequence but is published on the host stream, so a client can
/// distinguish a global delivery from the thread stream it may also be subscribed to. A transient
/// frame keeps the stream it was published on and carries no sequence.
fn global_frame(envelope: &EventEnvelope, host_stream: &str) -> String {
    if envelope.seq > 0 {
        event_frame(
            envelope.seq,
            host_stream,
            &envelope.event,
            envelope.hook_event_id.as_deref(),
        )
    } else {
        event_frame(
            0,
            &envelope.stream_id,
            &envelope.event,
            envelope.hook_event_id.as_deref(),
        )
    }
}

/// Enqueue one frame while no command response is being produced on this connection.
///
/// A command's response must reach the client before the events that command caused, so the
/// forwarder and the command path share this gate.
async fn send_gated(
    gate: &Arc<AsyncMutex<()>>,
    out: &mpsc::Sender<String>,
    frame: String,
) -> Result<(), ()> {
    let _guard = gate.lock().await;
    out.send(frame).await.map_err(|_| ())
}

fn command_from(method: &str, params: Value) -> Option<Command> {
    // JSON-RPC methods use dotted names while the shared `Command` tag is snake_case; a caller may
    // send either spelling, so normalising here keeps one authoritative command schema.
    let Value::Object(mut fields) = params else {
        return None;
    };
    fields.insert("method".to_owned(), Value::String(method.replace('.', "_")));
    let command = serde_json::from_value::<Command>(Value::Object(fields)).ok()?;
    (!matches!(command, Command::Unknown)).then_some(command)
}

/// Whether every referenced attachment exists and was uploaded for `thread_id`.
async fn attachments_belong_to_thread(
    state: &ServerState,
    thread_id: &str,
    attachment_ids: &[String],
) -> bool {
    for attachment_id in attachment_ids {
        match state.storage.get_attachment(attachment_id).await {
            Ok(Some(record)) if record.thread_id.as_deref() == Some(thread_id) => {}
            _ => return false,
        }
    }
    true
}

/// Describe this host for `session.hello`, the readiness frame and the diagnostics bundle.
pub(crate) fn host_descriptor(state: &ServerState) -> HostDescriptor {
    let browser = state.browser_capabilities();
    HostDescriptor {
        host_id: state.identity.host_id.clone(),
        display_name: state.identity.display_name.clone(),
        kind: state.config.host_kind,
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        server_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: PROTOCOL_VERSION,
        min_compatible_protocol: MIN_COMPATIBLE_PROTOCOL,
        available_providers: state.providers.summaries(),
        capabilities: HostCapabilities {
            supports_pty: true,
            supports_steering: true,
            supports_queued_messages: true,
            supports_paginated_diff: true,
            supports_attachments: true,
            max_attachment_bytes: state.max_attachment_bytes,
            supports_sdk_bridge: state.supports_sdk_bridge,
            supports_remote_fs: true,
            supports_diagnostics: true,
            supports_pr_sync: true,
            supports_issue_sync: true,
            supports_handoff: true,
            supports_workspace_reopen: true,
            supports_background_tasks: true,
            supports_worktree_bootstrap: true,
            supports_review_notes: true,
            supports_worktree_resources: true,
            supports_cli_control: true,
            supports_plugins: true,
            supports_browser: browser.supports_browser,
            supports_native_browser_window: browser.supports_native_browser_window,
            supports_browser_screencast: browser.supports_browser_screencast,
            supports_browser_downloads: browser.supports_browser_downloads,
            supports_browser_devtools: browser.supports_browser_devtools,
            supports_cft_download: browser.supports_cft_download,
            browser_engine: browser.browser_engine,
        },
    }
}

/// Whether `token` is usable as an RFC 6455 subprotocol credential.
fn valid_token_charset(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn next_command_id() -> String {
    let ordinal = COMMAND_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{ordinal}", now_ms())
}

/// Readiness notification sent once the socket is accepted, before any client request.
fn ready_frame(host: &HostDescriptor, session_id: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "method": "braid.ready",
        "params": { "host": host, "session_id": session_id },
    }))
    .unwrap_or_default()
}

fn commit_frame(envelope: &EventEnvelope) -> String {
    event_frame(
        envelope.seq,
        &envelope.stream_id,
        &envelope.event,
        envelope.hook_event_id.as_deref(),
    )
}

fn event_frame(
    seq: i64,
    stream_id: &str,
    event: &ServerEvent,
    hook_event_id: Option<&str>,
) -> String {
    serde_json::to_string(&EventFrame {
        jsonrpc: "2.0",
        method: "braid.event",
        seq,
        stream_id,
        event,
        hook_event_id,
    })
    .unwrap_or_default()
}

fn success(id: RpcId, result: Value) -> String {
    serde_json::to_string(&RpcSuccess {
        jsonrpc: "2.0".to_owned(),
        id,
        result,
    })
    .unwrap_or_default()
}

fn error_frame(id: RpcId, code: i64, message: impl Into<String>) -> String {
    serde_json::to_string(&RpcErrorResponse {
        jsonrpc: "2.0".to_owned(),
        id,
        error: RpcErrorObject {
            code,
            message: message.into(),
            data: None,
        },
    })
    .unwrap_or_default()
}

/// Render a rejected result-document command as an error frame naming its wire code.
fn rejected_frame(id: RpcId, error: Option<braid_protocol::http::ErrorBody>) -> String {
    let (code, message) = error.map(|body| (body.code, body.message)).unwrap_or((
        braid_protocol::error::ErrorCode::InvalidRequest,
        "the command was rejected".to_owned(),
    ));
    error_frame(id, -32000, format!("{code}: {message}"))
}

async fn send(out: &mpsc::Sender<String>, frame: String) {
    let _ = out.send(frame).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use braid_protocol::domain::ToolCallProgress;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;
    use tokio::sync::broadcast;

    const THREAD: &str = "thread-1";

    fn envelope(event: ServerEvent) -> EventEnvelope {
        EventEnvelope {
            seq: 0,
            stream_id: thread_stream_id(THREAD),
            event,
            hook_event_id: None,
        }
    }

    fn text_delta(
        turn_id: &str,
        delta_seq: u64,
        segment_id: Option<&str>,
        text: &str,
    ) -> EventEnvelope {
        envelope(ServerEvent::TextDelta {
            thread_id: THREAD.to_owned(),
            turn_id: turn_id.to_owned(),
            delta_seq,
            text: text.to_owned(),
            segment_id: segment_id.map(str::to_owned),
        })
    }

    fn reasoning_delta(
        turn_id: &str,
        delta_seq: u64,
        segment_id: Option<&str>,
        text: &str,
    ) -> EventEnvelope {
        envelope(ServerEvent::ReasoningDelta {
            thread_id: THREAD.to_owned(),
            turn_id: turn_id.to_owned(),
            delta_seq,
            text: text.to_owned(),
            segment_id: segment_id.map(str::to_owned),
        })
    }

    fn tool_progress() -> EventEnvelope {
        envelope(ServerEvent::ToolProgress {
            thread_id: THREAD.to_owned(),
            turn_id: "turn-1".to_owned(),
            progress: ToolCallProgress::default(),
        })
    }

    fn interrupted(turn_id: &str) -> EventEnvelope {
        envelope(ServerEvent::TurnInterrupted {
            thread_id: THREAD.to_owned(),
            turn_id: turn_id.to_owned(),
        })
    }

    async fn collect_forwarded(
        delta_coalesce_ms: u64,
        capacity: usize,
        envelopes: Vec<EventEnvelope>,
        hot: Option<braid_protocol::rpc::TurnHotSnapshot>,
        expected: usize,
    ) -> Vec<Value> {
        let (tx, rx) = broadcast::channel(capacity.max(1));
        for envelope in envelopes {
            tx.send(envelope).expect("broadcast envelope");
        }
        let subscription = Subscription {
            thread_id: THREAD.to_owned(),
            rx,
            committed_seq: 0,
            hot,
            approvals: Vec::new(),
            replay: Vec::new(),
            replay_truncated: false,
        };
        let (out, mut out_rx) = mpsc::channel(64);
        let handle = spawn_forwarder(
            out,
            subscription,
            THREAD.to_owned(),
            Arc::new(AsyncMutex::new(())),
            delta_coalesce_ms,
        );
        let mut frames = Vec::new();
        for _ in 0..expected {
            let frame = tokio::time::timeout(Duration::from_secs(2), out_rx.recv())
                .await
                .expect("forwarder should emit a frame")
                .expect("outbound channel should stay open");
            frames.push(serde_json::from_str::<Value>(&frame).expect("JSON frame"));
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(80), out_rx.recv())
                .await
                .is_err(),
            "forwarder emitted an unexpected extra frame"
        );
        handle.abort();
        let _ = tx;
        frames
    }

    fn event_type(frame: &Value) -> &str {
        frame["event"]["type"].as_str().unwrap_or_default()
    }

    #[test]
    fn event_frames_serialize_hook_event_id_only_when_present() {
        let event = ServerEvent::ThreadResyncRequired {
            thread_id: THREAD.to_owned(),
        };
        let bare: Value =
            serde_json::from_str(&event_frame(1, &thread_stream_id(THREAD), &event, None))
                .expect("bare JSON frame");
        assert!(
            bare.get("hook_event_id").is_none(),
            "non-notification frames keep the legacy shape: {bare}"
        );

        let with_id: Value = serde_json::from_str(&event_frame(
            1,
            &thread_stream_id(THREAD),
            &event,
            Some("approval.waiting:a-1:pending"),
        ))
        .expect("identified JSON frame");
        assert_eq!(
            with_id["hook_event_id"],
            json!("approval.waiting:a-1:pending")
        );

        let envelope = EventEnvelope {
            seq: 5,
            stream_id: thread_stream_id(THREAD),
            event: ServerEvent::AuthRequired {
                thread_id: THREAD.to_owned(),
                provider: "codex".to_owned(),
                message: "expired".to_owned(),
            },
            hook_event_id: Some("auth.required:thread-1:codex".to_owned()),
        };
        let global: Value =
            serde_json::from_str(&global_frame(&envelope, "host:host-1")).expect("global frame");
        assert_eq!(global["seq"], json!(5));
        assert_eq!(global["stream_id"], json!("host:host-1"));
        assert_eq!(
            global["hook_event_id"],
            json!("auth.required:thread-1:codex")
        );

        let commit: Value = serde_json::from_str(&commit_frame(&envelope)).expect("commit frame");
        assert_eq!(commit["stream_id"], json!(thread_stream_id(THREAD)));
        assert_eq!(
            commit["hook_event_id"],
            json!("auth.required:thread-1:codex")
        );

        let transient = EventEnvelope {
            seq: 0,
            stream_id: "browser".to_owned(),
            event: ServerEvent::BrowserApprovalRequested {
                approval: braid_protocol::browser::BrowserApproval {
                    approval_id: "ba-1".to_owned(),
                    session_id: "s-1".to_owned(),
                    status: braid_protocol::browser::BrowserApprovalStatus::Pending,
                    ..Default::default()
                },
            },
            hook_event_id: Some("browser_approval.waiting:s-1:ba-1:pending".to_owned()),
        };
        let transient_global: Value =
            serde_json::from_str(&global_frame(&transient, "host:host-1"))
                .expect("transient global frame");
        assert_eq!(transient_global["seq"], json!(0));
        assert_eq!(transient_global["stream_id"], json!("browser"));
        assert_eq!(
            transient_global["hook_event_id"],
            json!("browser_approval.waiting:s-1:ba-1:pending")
        );
    }

    #[tokio::test]
    async fn delta_coalescing_preserves_order_and_flushes_every_boundary() {
        let envelopes = vec![
            text_delta("turn-1", 1, Some("seg-a"), "Hel"),
            text_delta("turn-1", 2, Some("seg-a"), "lo"),
            reasoning_delta("turn-1", 3, Some("seg-a"), "think"),
            text_delta("turn-1", 4, Some("seg-a"), " tail"),
            text_delta("turn-1", 5, Some("seg-b"), "other"),
            text_delta("turn-2", 6, Some("seg-b"), "turn2"),
            tool_progress(),
            text_delta("turn-2", 7, Some("seg-b"), "ab"),
            text_delta("turn-2", 8, Some("seg-b"), "cd"),
            interrupted("turn-2"),
        ];
        let frames = collect_forwarded(10, 32, envelopes, None, 8).await;

        assert_eq!(event_type(&frames[0]), "text_delta");
        assert_eq!(frames[0]["event"]["text"], json!("Hello"));
        assert_eq!(frames[0]["event"]["delta_seq"], json!(2));

        assert_eq!(event_type(&frames[1]), "reasoning_delta");
        assert_eq!(frames[1]["event"]["text"], json!("think"));
        assert_eq!(frames[1]["event"]["delta_seq"], json!(3));

        assert_eq!(event_type(&frames[2]), "text_delta");
        assert_eq!(frames[2]["event"]["segment_id"], json!("seg-a"));
        assert_eq!(frames[2]["event"]["text"], json!(" tail"));
        assert_eq!(frames[2]["event"]["delta_seq"], json!(4));

        assert_eq!(event_type(&frames[3]), "text_delta");
        assert_eq!(frames[3]["event"]["segment_id"], json!("seg-b"));
        assert_eq!(frames[3]["event"]["text"], json!("other"));
        assert_eq!(frames[3]["event"]["delta_seq"], json!(5));

        assert_eq!(event_type(&frames[4]), "text_delta");
        assert_eq!(frames[4]["event"]["turn_id"], json!("turn-2"));
        assert_eq!(frames[4]["event"]["text"], json!("turn2"));
        assert_eq!(frames[4]["event"]["delta_seq"], json!(6));

        assert_eq!(event_type(&frames[5]), "tool_progress");

        assert_eq!(event_type(&frames[6]), "text_delta");
        assert_eq!(frames[6]["event"]["text"], json!("abcd"));
        assert_eq!(frames[6]["event"]["delta_seq"], json!(8));

        assert_eq!(event_type(&frames[7]), "turn_interrupted");
        assert_eq!(frames[7]["event"]["turn_id"], json!("turn-2"));
    }

    #[tokio::test]
    async fn zero_coalesce_window_keeps_every_delta_frame() {
        let envelopes = vec![
            text_delta("turn-1", 1, Some("seg-a"), "a"),
            text_delta("turn-1", 2, Some("seg-a"), "b"),
        ];
        let frames = collect_forwarded(0, 8, envelopes, None, 2).await;
        assert_eq!(event_type(&frames[0]), "text_delta");
        assert_eq!(frames[0]["event"]["text"], json!("a"));
        assert_eq!(frames[0]["event"]["delta_seq"], json!(1));
        assert_eq!(event_type(&frames[1]), "text_delta");
        assert_eq!(frames[1]["event"]["text"], json!("b"));
        assert_eq!(frames[1]["event"]["delta_seq"], json!(2));
    }

    #[tokio::test]
    async fn reconnect_filtering_runs_before_delta_coalescing() {
        let hot = braid_protocol::rpc::TurnHotSnapshot {
            turn_id: "turn-1".to_owned(),
            delta_seq: 2,
            ..Default::default()
        };
        let envelopes = vec![
            text_delta("turn-1", 1, Some("seg-a"), "a"),
            text_delta("turn-1", 2, Some("seg-a"), "b"),
            text_delta("turn-1", 3, Some("seg-a"), "c"),
            text_delta("turn-1", 4, Some("seg-a"), "d"),
        ];
        let frames = collect_forwarded(10, 16, envelopes, Some(hot), 1).await;
        assert_eq!(event_type(&frames[0]), "text_delta");
        assert_eq!(frames[0]["event"]["text"], json!("cd"));
        assert_eq!(frames[0]["event"]["delta_seq"], json!(4));
    }

    #[tokio::test]
    async fn lagged_subscription_emits_resync_before_coalesced_frames() {
        let envelopes = (1..=4)
            .map(|seq| text_delta("turn-1", seq, Some("seg-a"), &format!("{seq}")))
            .collect();
        let frames = collect_forwarded(10, 2, envelopes, None, 2).await;
        assert_eq!(event_type(&frames[0]), "thread_resync_required");
        assert_eq!(event_type(&frames[1]), "text_delta");
        assert_eq!(frames[1]["event"]["text"], json!("34"));
        assert_eq!(frames[1]["event"]["delta_seq"], json!(4));
    }

    #[tokio::test]
    async fn hundred_fake_subprotocols_reject_before_any_verify_attempt() {
        let mut protocols = vec![WS_SUBPROTOCOL.to_owned(), auth_token_for_test()];
        protocols.extend((0..100).map(|index| format!("auth.fake{index}")));
        let attempts = AtomicUsize::new(0);
        let result = authenticate_protocols(&protocols, |_token| {
            let attempts = &attempts;
            async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                false
            }
        })
        .await;
        assert_eq!(result.err(), Some(StatusCode::UNAUTHORIZED));
        let attempts = attempts.load(Ordering::SeqCst);
        assert!(
            attempts <= 1,
            "expected at most one verify attempt: {attempts}"
        );
    }

    fn auth_token_for_test() -> String {
        format!("auth.{}", "0".repeat(64))
    }

    #[tokio::test]
    async fn protocol_verification_stops_at_first_valid_auth_token() {
        let protocols = vec![
            WS_SUBPROTOCOL.to_owned(),
            "auth.bad".to_owned(),
            "auth.good".to_owned(),
            "auth.later".to_owned(),
        ];
        let attempts = AtomicUsize::new(0);
        let result = authenticate_protocols(&protocols, |token| {
            let attempts = &attempts;
            async move {
                attempts.fetch_add(1, Ordering::SeqCst);
                token == "good"
            }
        })
        .await
        .expect("protocol header within cap");
        assert!(result.0, "braid.v1 must be detected");
        assert!(result.1, "the valid auth token must authenticate");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            2,
            "verification must stop once the first valid token succeeds"
        );
    }

    #[test]
    fn subprotocol_count_is_capped_at_eight() {
        let eight = vec!["x".to_owned(); MAX_WS_SUBPROTOCOLS];
        assert!(select_protocols(&eight).is_ok());
        let nine = vec!["x".to_owned(); MAX_WS_SUBPROTOCOLS + 1];
        assert_eq!(
            select_protocols(&nine).err(),
            Some(StatusCode::UNAUTHORIZED)
        );
    }

    #[test]
    fn raw_subprotocol_header_counts_repeated_tokens() {
        let mut headers = HeaderMap::new();
        let repeated = std::iter::once("braid.v1")
            .chain(vec!["auth.fake"; 100])
            .collect::<Vec<_>>()
            .join(", ");
        headers.insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_str(&repeated).expect("header value"),
        );
        assert_eq!(requested_subprotocol_count(&headers), 101);
    }

    #[test]
    fn origin_failure_throttle_blocks_after_limit_and_resets() {
        let mut throttle = OriginFailureThrottle::default();
        let key = "origin".to_owned();
        let now = 1_000;
        for _ in 0..ORIGIN_FAILURE_LIMIT {
            assert!(!throttle.blocked(&key, now));
            throttle.record_failure(key.clone(), now);
        }
        assert!(throttle.blocked(&key, now));
        assert!(throttle.blocked(&key, now + ORIGIN_COOLDOWN_BASE_MS - 1));
        assert!(!throttle.blocked(&key, now + ORIGIN_COOLDOWN_BASE_MS));
        throttle.reset(&key);
        assert!(!throttle.blocked(&key, now));
    }
}
