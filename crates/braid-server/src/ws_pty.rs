//! Authenticated terminal WebSocket at `/ws/pty/:session_id`.
//!
//! The upgrade uses the same Origin allowlist, query rejection and dual credential rules as the
//! JSON-RPC control channel, and refuses an unknown or evicted session before it upgrades. Once
//! attached, binary frames carry raw terminal input and output while text frames carry typed
//! control messages. Output replay and live streaming use the adapter's bounded coalescer, so one
//! stalled terminal client never applies backpressure to the child or to another connection.

use std::sync::Arc;

use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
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

/// Authenticate and attach one `/ws/pty/:session_id` request.
pub(crate) async fn handler(
    mut ws: WebSocketUpgrade,
    State(state): State<Arc<ServerState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<axum::response::Response, StatusCode> {
    authenticate_upgrade(&state, &mut ws, &headers, &uri).await?;
    let attachment = state
        .pty
        .attach(&session_id)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state, session_id, attachment)))
}

/// Replay retained output, stream live output and serve control frames until the child exits.
async fn handle_socket(
    socket: WebSocket,
    state: Arc<ServerState>,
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
                            None => retained_exit_code(&state, &session_id).await,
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

/// Read the exit code of a retained session from whichever workspace still lists it.
///
/// The attachment only knows a session identifier, and an exited session keeps its replay buffer
/// until it is closed, so the retained listing is the authoritative source once the live channel
/// has closed.
async fn retained_exit_code(state: &ServerState, session_id: &str) -> Option<i32> {
    let workspaces = state
        .storage
        .read_string_column("SELECT workspace_id FROM proj_workspaces")
        .await
        .ok()?;
    for workspace_id in workspaces {
        for session in state.pty.list_sessions(&workspace_id).await.sessions {
            if session.session_id == session_id {
                return session.exit_code;
            }
        }
    }
    None
}
