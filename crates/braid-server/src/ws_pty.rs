//! Authenticated terminal WebSocket at `/ws/pty/:session_id`.
//!
//! The upgrade uses the same Origin allowlist, query rejection and dual credential rules as the
//! JSON-RPC control channel, and refuses an unknown or evicted session before it upgrades. Once
//! attached, binary frames carry raw terminal input and output while text frames carry typed
//! control messages. Output replay and live streaming use the adapter's bounded coalescer, so one
//! stalled terminal client never applies backpressure to the child or to another connection.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Extension;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use braid_protocol::domain::WorkspaceStatus;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{PtyClientMessage, PtyServerMessage};
use braid_pty::PtyAttachment;
use futures_util::SinkExt;
use futures_util::StreamExt;
use futures_util::stream::SplitSink;

use crate::state::ServerState;
use crate::ws_rpc::authenticate_upgrade;

/// Smallest accepted terminal width in cells, matching the adapter's create and resize range.
const MIN_COLS: u16 = 1;
/// Largest accepted terminal width in cells.
const MAX_COLS: u16 = 500;
/// Smallest accepted terminal height in rows.
const MIN_ROWS: u16 = 1;
/// Largest accepted terminal height in rows.
const MAX_ROWS: u16 = 200;
/// Failed attaches one source may make inside the failure window before it is throttled.
const ATTACH_FAILURE_LIMIT: usize = 8;
/// Sliding window that bounds failed terminal session attempts.
const ATTACH_FAILURE_WINDOW: Duration = Duration::from_secs(10);
/// Most source buckets the throttle remembers at once.
const MAX_THROTTLED_SOURCES: usize = 4096;

/// Per-source sliding-window throttle for failed terminal session attaches and deletes.
///
/// Successful access clears the source's history. Unknown, foreign-workspace and ownerless
/// sessions count as failures, so repeated probing cannot be used to enumerate identifiers.
#[derive(Default)]
pub(crate) struct AttachThrottle {
    failures: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl AttachThrottle {
    /// Whether `source` has remaining attempts in the current window.
    pub(crate) fn allows(&self, source: IpAddr) -> bool {
        self.allows_at(source, Instant::now())
    }

    fn allows_at(&self, source: IpAddr, now: Instant) -> bool {
        let mut failures = lock(&self.failures);
        let Some(entries) = failures.get_mut(&source) else {
            return true;
        };
        prune(entries, now);
        if entries.is_empty() {
            failures.remove(&source);
            return true;
        }
        entries.len() < ATTACH_FAILURE_LIMIT
    }

    /// Record one failed attempt that answered as an unknown session.
    pub(crate) fn record_failure(&self, source: IpAddr) {
        let now = Instant::now();
        let mut failures = lock(&self.failures);
        if !failures.contains_key(&source)
            && failures.len() >= MAX_THROTTLED_SOURCES
            && let Some(evict) = failures.keys().next().copied()
        {
            failures.remove(&evict);
        }
        let entries = failures.entry(source).or_default();
        prune(entries, now);
        entries.push_back(now);
    }

    /// Forget a source's failures after a successful access.
    pub(crate) fn clear(&self, source: IpAddr) {
        lock(&self.failures).remove(&source);
    }
}

/// Lock a mutex while treating a poisoned lock as still usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Drop failures older than the sliding window.
fn prune(entries: &mut VecDeque<Instant>, now: Instant) {
    while entries
        .front()
        .is_some_and(|at| now.saturating_duration_since(*at) >= ATTACH_FAILURE_WINDOW)
    {
        entries.pop_front();
    }
}

/// The peer address attached by the listener, or a shared bucket when a test router has none.
pub(crate) fn peer_ip(peer: Option<Extension<ConnectInfo<SocketAddr>>>) -> IpAddr {
    peer.map_or(
        IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
        |Extension(ConnectInfo(peer))| peer.ip(),
    )
}

/// The active workspace that owns `session_id`, when the listener still knows it.
pub(crate) async fn owned_workspace(state: &ServerState, session_id: &str) -> Option<String> {
    let workspace_id = state.pty.workspace_of(session_id).await?;
    let workspace = state.storage.get_workspace(&workspace_id).await.ok()??;
    (workspace.status == WorkspaceStatus::Active).then_some(workspace_id)
}

/// Authenticate and attach one `/ws/pty/:session_id` request.
pub(crate) async fn handler(
    mut ws: WebSocketUpgrade,
    State(state): State<Arc<ServerState>>,
    Path(session_id): Path<String>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<axum::response::Response, StatusCode> {
    authenticate_upgrade(&state, &mut ws, &headers, &uri).await?;
    let source = peer_ip(peer);
    if !state.pty_attach_throttle.allows(source) {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    let Some(workspace_id) = owned_workspace(&state, &session_id).await else {
        state.pty_attach_throttle.record_failure(source);
        return Err(StatusCode::NOT_FOUND);
    };
    let attachment = match state
        .pty
        .attach_in_workspace(&workspace_id, &session_id)
        .await
    {
        Ok(attachment) => attachment,
        Err(_) => {
            state.pty_attach_throttle.record_failure(source);
            return Err(StatusCode::NOT_FOUND);
        }
    };
    state.pty_attach_throttle.clear(source);
    Ok(ws.on_upgrade(move |socket| {
        handle_socket(socket, state, workspace_id, session_id, attachment)
    }))
}

/// Replay retained output, stream live output and serve control frames until the child exits.
async fn handle_socket(
    socket: WebSocket,
    state: Arc<ServerState>,
    workspace_id: String,
    session_id: String,
    attachment: PtyAttachment,
) {
    let (mut sink, mut stream) = socket.split();
    let PtyAttachment {
        backlog,
        mut output,
        exit_code,
    } = attachment;

    if !backlog.is_empty() && sink.send(Message::Binary(backlog.into())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            frame = output.recv() => {
                match frame {
                    Some(chunk) => {
                        if sink.send(Message::Binary(chunk.into())).await.is_err() {
                            return;
                        }
                    }
                    None => {
                        // The adapter closes the live channel only after the child exited and its
                        // pulses were published, so the retained exit code is already readable.
                        let exit_code = match exit_code {
                            Some(code) => Some(code),
                            None => retained_exit_code(&state, &workspace_id, &session_id).await,
                        };
                        let message = PtyServerMessage::Exit { exit_code };
                        let _ = send_json(&mut sink, &message).await;
                        let close = CloseFrame {
                            code: 1000,
                            reason: Utf8Bytes::from_static(""),
                        };
                        let _ = sink.send(Message::Close(Some(close))).await;
                        return;
                    }
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Binary(input))) => {
                        if !input.is_empty() {
                            let _ = state.pty.write_input(&session_id, &input).await;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        handle_control(&state, &session_id, text.as_str(), &mut sink).await;
                    }
                    Some(Ok(Message::Close(_))) | None => return,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => return,
                }
            }
        }
    }
}

/// Apply one client text frame, reporting a typed error without closing a running session.
async fn handle_control(
    state: &ServerState,
    session_id: &str,
    text: &str,
    sink: &mut SplitSink<WebSocket, Message>,
) {
    let message = match serde_json::from_str::<PtyClientMessage>(text) {
        Ok(message) => message,
        Err(_) => {
            let _ = send_error(sink, "malformed terminal control frame").await;
            return;
        }
    };
    match message {
        PtyClientMessage::Resize { cols, rows } => {
            if !(MIN_COLS..=MAX_COLS).contains(&cols) || !(MIN_ROWS..=MAX_ROWS).contains(&rows) {
                let _ = send_error(
                    sink,
                    format!(
                        "terminal size must be {MIN_COLS}..={MAX_COLS} by {MIN_ROWS}..={MAX_ROWS}"
                    ),
                )
                .await;
                return;
            }
            if let Err(error) = state.pty.resize_session(session_id, cols, rows).await {
                let _ = send_typed_error(sink, error.code(), error.message().to_owned()).await;
            }
        }
        PtyClientMessage::Unknown => {
            let _ = send_error(sink, "unknown terminal control frame").await;
        }
    }
}

/// Send one validation error frame.
async fn send_error(sink: &mut SplitSink<WebSocket, Message>, message: impl Into<String>) {
    let _ = send_typed_error(sink, ErrorCode::ValidationFailed, message.into()).await;
}

/// Send one error frame carrying an explicit wire code.
async fn send_typed_error(
    sink: &mut SplitSink<WebSocket, Message>,
    code: ErrorCode,
    message: String,
) {
    let frame = PtyServerMessage::Error { code, message };
    let _ = send_json(sink, &frame).await;
}

/// Serialize and send one text control frame.
async fn send_json(
    sink: &mut SplitSink<WebSocket, Message>,
    message: &PtyServerMessage,
) -> Result<(), ()> {
    let text = serde_json::to_string(message).map_err(|_| ())?;
    sink.send(Message::Text(text.into())).await.map_err(|_| ())
}

/// Read the exit code of a retained session from the workspace that owns it.
///
/// The attachment only knows a session identifier, and an exited session keeps its replay buffer
/// until it is closed, so the owning workspace's retained listing is the authoritative source once
/// the live channel has closed.
async fn retained_exit_code(
    state: &ServerState,
    workspace_id: &str,
    session_id: &str,
) -> Option<i32> {
    state
        .pty
        .list_sessions(workspace_id)
        .await
        .sessions
        .into_iter()
        .find(|session| session.session_id == session_id)
        .and_then(|session| session.exit_code)
}
