//! JSON-RPC control channel with Origin and RFC 6455 subprotocol authentication.
//!
//! The handshake verifies the browser Origin and a token carried in `Sec-WebSocket-Protocol`
//! (or a same-origin session cookie), then echoes only `braid.v1`. Every accepted socket serves
//! `session.hello`, `thread.subscribe` and the runtime command methods, and fans committed and
//! transient events out as flat `braid.event` frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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
    Command, CommandEnvelope, CommandStatus, EventEnvelope, GlobalSubscribeResult, HelloParams,
    HelloResult, PongResult, ProviderRefreshResult, ProviderUpdateCheckResult,
    ProviderUpdateStartParams, ProviderUpdateStatusParams, RpcErrorObject, RpcErrorResponse, RpcId,
    RpcRequest, RpcSuccess, ThreadSubscribeParams, ThreadSubscribeResult,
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
/// Coalescing window applied to live events so one burst costs one wakeup and one write.
const LIVE_COALESCE: std::time::Duration = std::time::Duration::from_millis(10);

static COMMAND_SEQ: AtomicU64 = AtomicU64::new(0);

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
];

/// One JSON-RPC frame pushing a server event to a subscribed client.
#[derive(serde::Serialize)]
struct EventFrame<'a> {
    jsonrpc: &'static str,
    method: &'static str,
    seq: i64,
    stream_id: &'a str,
    event: &'a ServerEvent,
}

/// Authenticate and upgrade one `/ws/rpc` request.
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

    let protocols: Vec<String> = ws
        .requested_protocols()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();
    let has_v1 = protocols.iter().any(|protocol| protocol == WS_SUBPROTOCOL);

    let mut token_authenticated = false;
    for protocol in &protocols {
        let Some(token) = protocol.strip_prefix("auth.") else {
            continue;
        };
        // The credential is an RFC 6455 subprotocol token, so anything outside the token charset
        // is malformed before it can reach the verifier.
        if valid_token_charset(token) && matches!(state.tokens.verify(token).await, Ok(Some(_))) {
            token_authenticated = true;
        }
    }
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

    match headers.get(header::ORIGIN) {
        Some(origin) => {
            let accepted = origin
                .to_str()
                .ok()
                .is_some_and(|origin| origin_accepted(state, headers, origin));
            if !accepted {
                return Err(StatusCode::FORBIDDEN);
            }
        }
        // No browser can omit `Origin`, so only a non-browser token client may upgrade without
        // one. A session cookie presented by an unknown page must never be trusted here.
        None if cookie_authenticated && !token_authenticated => {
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
                        send(out, event_frame(0, &thread_stream_id(&thread_id), &event)).await;
                    }
                    subscriptions.thread =
                        Some(spawn_forwarder(out.clone(), live, thread_id, gate.clone()));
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
        // installed provider with a degraded catalog may start its managed server on demand.
        "provider_refresh" => {
            let result = ProviderRefreshResult {
                providers: state.providers.refresh_on_demand().await,
            };
            send(out, success(id, json!(result))).await;
        }
        // Provider update maintenance also answers directly: a check can wait on the network and a
        // job poll must never serialize behind a running turn command.
        "provider_update_check" | "provider.update_check" => {
            let Some(maintenance) = state.provider_maintenance.as_deref() else {
                send(
                    out,
                    error_frame(id, -32601, "provider maintenance is unavailable"),
                )
                .await;
                return;
            };
            let result = ProviderUpdateCheckResult {
                providers: maintenance.check().await,
            };
            send(out, success(id, json!(result))).await;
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
    let thread = state
        .storage
        .get_thread(&params.thread_id)
        .await?
        .ok_or(CoreError::NotFound)?;
    let live = if params.last_seq == 0 {
        // A fresh subscribe already receives the authoritative turns, subagents, hot state and
        // activities, so replaying every past child-run delta and tool progress would only add
        // bulk. A reconnect from a known cursor keeps every event type but still bounds the window.
        state
            .runtime
            .bus()
            .open_subscription_bounded(
                &state.storage,
                &params.thread_id,
                0,
                MAX_WS_REPLAY_EVENTS,
                true,
            )
            .await?
    } else {
        state
            .runtime
            .bus()
            .open_subscription_bounded(
                &state.storage,
                &params.thread_id,
                params.last_seq,
                MAX_WS_REPLAY_EVENTS,
                false,
            )
            .await?
    };
    let activities = state
        .storage
        .list_thread_activities(&params.thread_id)
        .await?;
    let turns = state.storage.list_turns(&params.thread_id).await?;
    let queued_turns = state.storage.list_queued_turns(&params.thread_id).await?;
    let mut action_approvals = Vec::new();
    for record in state
        .storage
        .list_pending_action_approvals(&thread.workspace_id)
        .await?
    {
        action_approvals.push(braid_core::storage::action_approval_to_wire(&record)?);
    }
    let attachments = state
        .storage
        .list_attachments(&params.thread_id)
        .await?
        .iter()
        .map(|record| braid_core::storage::attachment_to_wire(record, &params.thread_id))
        .collect();
    let subagents = state
        .storage
        .list_subagent_summaries(&params.thread_id)
        .await?;
    let background_tasks = state
        .storage
        .list_background_tasks_by_thread(&params.thread_id)
        .await?;
    let mut approvals = live.approvals.clone();
    for approval in state
        .storage
        .list_pending_approvals(&params.thread_id)
        .await?
    {
        if !approvals
            .iter()
            .any(|known| known.approval_id == approval.approval_id)
        {
            approvals.push(approval);
        }
    }
    let result = ThreadSubscribeResult {
        thread,
        turns,
        queued_turns,
        approvals,
        committed_seq: live.committed_seq,
        hot: live.hot.clone(),
        action_approvals,
        attachments,
        subagents,
        activities,
        background_tasks,
        replay_truncated: live.replay_truncated,
    };
    // The hidden "No Project" space runs in a shared scratch root, so its threads never attach a
    // workspace watcher for that root.
    let hidden_project = state
        .storage
        .project_is_hidden(&result.thread.project_id)
        .await?;
    if !hidden_project
        && let Some(workspace) = state
            .storage
            .get_workspace(&result.thread.workspace_id)
            .await?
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
/// Received frames are held for a short coalescing window and then written as one burst, which
/// keeps an event storm from turning into one task wakeup per token while preserving order.
fn spawn_forwarder(
    out: mpsc::Sender<String>,
    mut subscription: Subscription,
    thread_id: String,
    gate: Arc<AsyncMutex<()>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let mut pending = Vec::new();
            let mut lagged = false;
            match subscription.rx.recv().await {
                Ok(envelope) => pending.push(envelope),
                Err(broadcast::error::RecvError::Lagged(_)) => lagged = true,
                Err(broadcast::error::RecvError::Closed) => break,
            }
            tokio::time::sleep(LIVE_COALESCE).await;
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
                let frame = event_frame(0, &thread_stream_id(&thread_id), &event);
                if send_gated(&gate, &out, frame).await.is_err() {
                    break;
                }
            }
            let mut failed = false;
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
            if failed {
                break;
            }
        }
    })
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
        event_frame(envelope.seq, host_stream, &envelope.event)
    } else {
        event_frame(0, &envelope.stream_id, &envelope.event)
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
            // Remote browsing is offered only when the host actually has roots to sandbox against.
            supports_remote_fs: !state.allowed_project_roots.is_empty(),
            supports_diagnostics: true,
            supports_pr_sync: true,
            supports_issue_sync: true,
            supports_handoff: true,
            supports_workspace_reopen: true,
            supports_background_tasks: true,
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
    event_frame(envelope.seq, &envelope.stream_id, &envelope.event)
}

fn event_frame(seq: i64, stream_id: &str, event: &ServerEvent) -> String {
    serde_json::to_string(&EventFrame {
        jsonrpc: "2.0",
        method: "braid.event",
        seq,
        stream_id,
        event,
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
