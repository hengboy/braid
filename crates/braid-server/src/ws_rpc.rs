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
use braid_core::runtime::event_bus::{Subscription, thread_stream_id};
use braid_protocol::domain::{ApprovalDecision, ServerEvent};
use braid_protocol::host::{HostCapabilities, HostDescriptor};
use braid_protocol::rpc::{
    Command, CommandEnvelope, EventEnvelope, HelloParams, HelloResult, RpcErrorObject,
    RpcErrorResponse, RpcId, RpcRequest, RpcSuccess, ThreadSubscribeParams, ThreadSubscribeResult,
};
use braid_protocol::{MIN_COMPATIBLE_PROTOCOL, PROTOCOL_VERSION, WS_SUBPROTOCOL};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, broadcast, mpsc};
use tokio::task::JoinHandle;
use tracing::Instrument;

use crate::api_auth::session_cookie;
use crate::router::origin_is_same_authority;
use crate::state::ServerState;

/// Capacity of the per-connection outbound frame queue.
const OUTBOUND_CAPACITY: usize = 512;
/// Coalescing window applied to live events so one burst costs one wakeup and one write.
const LIVE_COALESCE: std::time::Duration = std::time::Duration::from_millis(10);

static COMMAND_SEQ: AtomicU64 = AtomicU64::new(0);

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
    if !origin_allowed(&state, &headers) {
        return Err(StatusCode::FORBIDDEN);
    }
    if uri.query().is_some_and(|query| !query.is_empty()) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let protocols: Vec<String> = ws
        .requested_protocols()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();
    let has_v1 = protocols.iter().any(|protocol| protocol == WS_SUBPROTOCOL);

    let mut authenticated = false;
    for protocol in &protocols {
        let Some(token) = protocol.strip_prefix("auth.") else {
            continue;
        };
        // The credential is an RFC 6455 subprotocol token, so anything outside the token charset
        // is malformed before it can reach the verifier.
        if valid_token_charset(token) && matches!(state.tokens.verify(token).await, Ok(Some(_))) {
            authenticated = true;
        }
    }
    // The cookie authenticates a browser this listener already serves. A cross-origin upgrade is
    // refused as 403 by the Origin check above even when it carries a valid session cookie, so a
    // foreign page never learns whether that cookie would have been accepted.
    if !authenticated && let Some(token) = session_cookie(&headers) {
        authenticated = matches!(state.tokens.verify(token).await, Ok(Some(_)));
    }

    if !has_v1 || !authenticated {
        return Err(StatusCode::UNAUTHORIZED);
    }

    ws.set_selected_protocol(HeaderValue::from_static(WS_SUBPROTOCOL));
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state)))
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
    let mut subscription: Option<JoinHandle<()>> = None;

    while let Some(message) = stream.next().await {
        let Ok(message) = message else { break };
        match message {
            Message::Text(text) => {
                if let Ok(request) = serde_json::from_str::<RpcRequest>(text.as_str()) {
                    handle_request(&state, &session_id, request, &out, &mut subscription, &gate)
                        .await;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    if let Some(task) = subscription {
        task.abort();
    }
    drop(out);
    let _ = writer.await;
}

async fn handle_request(
    state: &Arc<ServerState>,
    session_id: &str,
    request: RpcRequest,
    out: &mpsc::Sender<String>,
    subscription: &mut Option<JoinHandle<()>>,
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
                    if let Some(previous) = subscription.take() {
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
                    *subscription =
                        Some(spawn_forwarder(out.clone(), live, thread_id, gate.clone()));
                }
                Err(error) => send(out, error_frame(id, -32000, error.to_string())).await,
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
            let Some(command) = command_from(&method, params) else {
                send(out, error_frame(id, -32601, "method not found")).await;
                return;
            };
            let command_id = client_command_id.unwrap_or_else(next_command_id);
            let span = tracing::info_span!("rpc_command", correlation_id = %command_id);
            let envelope = CommandEnvelope {
                command_id,
                command,
            };
            let _guard = gate.lock().await;
            let frame = match state.runtime.submit(envelope).instrument(span).await {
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
    let live = state
        .runtime
        .bus()
        .open_subscription(&state.storage, &params.thread_id, params.last_seq)
        .await?;
    let turns = state.storage.list_turns(&params.thread_id).await?;
    let queued_turns = state.storage.list_queued_turns(&params.thread_id).await?;
    let result = ThreadSubscribeResult {
        thread,
        turns,
        queued_turns,
        approvals: live.approvals.clone(),
        committed_seq: live.committed_seq,
        hot: live.hot.clone(),
    };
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
    Some(match method {
        "message.submit" | "message_submit" => {
            Command::MessageSubmit(serde_json::from_value(params).ok()?)
        }
        "thread.create" | "thread_create" => {
            Command::ThreadCreate(serde_json::from_value(params).ok()?)
        }
        "turn.cancel" | "turn_cancel" => {
            #[derive(Deserialize)]
            struct Params {
                thread_id: String,
                turn_id: String,
                #[serde(default)]
                hold_queue: bool,
            }
            let params: Params = serde_json::from_value(params).ok()?;
            Command::TurnCancel {
                thread_id: params.thread_id,
                turn_id: params.turn_id,
                hold_queue: params.hold_queue,
            }
        }
        "queued_turn.cancel" | "queued_turn_cancel" => {
            #[derive(Deserialize)]
            struct Params {
                thread_id: String,
                turn_id: String,
            }
            let params: Params = serde_json::from_value(params).ok()?;
            Command::QueuedTurnCancel {
                thread_id: params.thread_id,
                turn_id: params.turn_id,
            }
        }
        "queue.resume" | "queue_resume" => {
            #[derive(Deserialize)]
            struct Params {
                thread_id: String,
            }
            let params: Params = serde_json::from_value(params).ok()?;
            Command::QueueResume {
                thread_id: params.thread_id,
            }
        }
        "approval.respond" | "approval_respond" => {
            #[derive(Deserialize)]
            struct Params {
                thread_id: String,
                approval_id: String,
                decision: ApprovalDecision,
                #[serde(default)]
                client_id: Option<String>,
            }
            let params: Params = serde_json::from_value(params).ok()?;
            Command::ApprovalRespond {
                thread_id: params.thread_id,
                approval_id: params.approval_id,
                decision: params.decision,
                client_id: params.client_id,
            }
        }
        _ => return None,
    })
}

fn host_descriptor(state: &ServerState) -> HostDescriptor {
    HostDescriptor {
        host_id: state.identity.host_id.clone(),
        display_name: state.identity.display_name.clone(),
        kind: state.config.host_kind.clone(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        server_version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: PROTOCOL_VERSION,
        min_compatible_protocol: MIN_COMPATIBLE_PROTOCOL,
        available_providers: state.providers.summaries(),
        capabilities: HostCapabilities {
            supports_pty: false,
            supports_steering: true,
            supports_queued_messages: true,
            supports_paginated_diff: false,
            supports_attachments: false,
            max_attachment_bytes: 0,
            supports_sdk_bridge: false,
        },
    }
}

fn origin_allowed(state: &ServerState, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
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
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    origin_is_same_authority(origin, host)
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

async fn send(out: &mpsc::Sender<String>, frame: String) {
    let _ = out.send(frame).await;
}
