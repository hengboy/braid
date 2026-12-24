//! Dedicated browser control WebSocket at `/ws/browser/:session_id`.
//!
//! The endpoint shares the strict Origin and dual-credential upgrade rules of `/ws/rpc` but is a
//! separate socket so binary screencast frames never contend with JSON-RPC control traffic. Binary
//! frames flow through a latest-frame watch channel: a slow client drops stale frames instead of
//! building a backlog, keeping preview latency low. Text frames carry typed control messages.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Extension;
use axum::extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use braid_browser::engine::ScreencastConfig;
use braid_protocol::browser::{
    BrowserInputEvent, BrowserReleaseControlRequest, BrowserTakeoverRequest, ClientToHost,
    HostToClient,
};
use braid_protocol::domain::ServerEvent;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::sync::watch;

use crate::api_browser::parse_window_bounds;
use crate::mcp::BrowserGateway;
use crate::state::ServerState;
use crate::ws_rpc::authenticate_upgrade;

/// Default screencast width when the client does not request one.
const DEFAULT_SCREENCAST_WIDTH: u32 = 1280;
/// Default screencast height when the client does not request one.
const DEFAULT_SCREENCAST_HEIGHT: u32 = 800;
/// Default screencast frame rate when the client does not request one.
const DEFAULT_SCREENCAST_FPS: u32 = 15;
/// Maximum accepted screencast width.
const MAX_SCREENCAST_WIDTH: u32 = 7680;
/// Maximum accepted screencast height.
const MAX_SCREENCAST_HEIGHT: u32 = 4320;

pub(crate) async fn handler(
    mut ws: WebSocketUpgrade,
    State(state): State<Arc<ServerState>>,
    Extension(gateway): Extension<Arc<BrowserGateway>>,
    Path(session_id): Path<String>,
    _peer: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<axum::response::Response, StatusCode> {
    authenticate_upgrade(&state, &mut ws, &headers, &uri).await?;
    if gateway.service().get_session(&session_id).await.is_err() {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state, gateway, session_id)))
}

async fn handle_socket(
    socket: WebSocket,
    state: Arc<ServerState>,
    gateway: Arc<BrowserGateway>,
    session_id: String,
) {
    let (mut sink, mut stream) = socket.split();
    let mut events = state.runtime.events();
    let mut prompt_events = gateway.service().subscribe_prompt_events();
    let active = Arc::new(AtomicBool::new(false));
    let (latest_tx, mut latest_rx) =
        watch::channel::<Option<(u64, Arc<braid_browser::engine::ScreencastFrame>)>>(None);
    let mut frames = gateway.engine().subscribe_screencast();
    let frame_task = {
        let active = Arc::clone(&active);
        let session_filter = session_id.clone();
        tokio::spawn(async move {
            let mut seq = 0u64;
            loop {
                match frames.recv().await {
                    Ok(frame) => {
                        if active.load(Ordering::Acquire) && frame.session_id == session_filter {
                            seq = seq.saturating_add(1);
                            let _ = latest_tx.send(Some((seq, frame)));
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    };

    loop {
        tokio::select! {
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if handle_client_text(
                            text.as_str(),
                            &state,
                            &gateway,
                            &session_id,
                            &active,
                            &mut sink,
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(payload))) => {
                        if sink.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
            changed = latest_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let frame = latest_rx.borrow_and_update().clone();
                if let Some((_seq, frame)) = frame
                    && sink.send(Message::Binary(frame.bytes.clone().into())).await.is_err()
                {
                    break;
                }
            }
            prompt = prompt_events.recv() => {
                match prompt {
                    Ok(frame) => {
                        let belongs = match &frame {
                            HostToClient::PagePrompt { prompt } => prompt.session_id == session_id,
                            HostToClient::PagePromptResolved {
                                session_id: target,
                                ..
                            } => *target == session_id,
                            _ => false,
                        };
                        if belongs && send_json(&mut sink, &frame).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {}
                }
            }
            event = events.recv() => {
                match event {
                    Ok(envelope) => {
                        if let Some(frame) = host_event_for_session(&gateway, &session_id, envelope.event).await
                            && send_json(&mut sink, &frame).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    frame_task.abort();
    if active.swap(false, Ordering::AcqRel) {
        let _ = gateway.service().stop_screencast(&session_id).await;
    }
    let close = CloseFrame {
        code: 1000,
        reason: Utf8Bytes::from_static(""),
    };
    let _ = sink.send(Message::Close(Some(close))).await;
}

async fn host_event_for_session(
    gateway: &BrowserGateway,
    session_id: &str,
    event: ServerEvent,
) -> Option<HostToClient> {
    match event {
        ServerEvent::BrowserSubagentUpdated { run } if run.session_id == session_id => {
            Some(HostToClient::SubagentUpdated { run })
        }
        ServerEvent::BrowserSubagentStepRecorded { run_id, step } => {
            let matches = gateway
                .service()
                .get_subagent(&run_id)
                .await
                .ok()
                .is_some_and(|detail| detail.run.session_id == session_id);
            matches.then_some(HostToClient::SubagentStepRecorded { run_id, step })
        }
        ServerEvent::BrowserSessionUpdated { session } if session.session_id == session_id => {
            Some(HostToClient::SessionUpdated { session })
        }
        ServerEvent::BrowserLeaseChanged {
            session_id: changed,
            lease,
        } if changed == session_id => Some(HostToClient::LeaseChanged {
            session_id: changed,
            lease,
        }),
        ServerEvent::BrowserApprovalRequested { approval } if approval.session_id == session_id => {
            Some(HostToClient::ApprovalRequested { approval })
        }
        ServerEvent::BrowserApprovalResolved { approval } if approval.session_id == session_id => {
            Some(HostToClient::ApprovalResolved { approval })
        }
        ServerEvent::BrowserDownloadUpdated { download } if download.session_id == session_id => {
            Some(HostToClient::DownloadUpdated { download })
        }
        ServerEvent::BrowserRuntimeDownloadProgress { progress } => {
            Some(HostToClient::RuntimeDownloadProgress { progress })
        }
        ServerEvent::BrowserAgentCursor {
            session_id: cursor_session_id,
            x,
            y,
            action_kind,
            label,
            timestamp_ms,
        } if cursor_session_id == session_id => Some(HostToClient::AgentCursor {
            session_id: cursor_session_id,
            x,
            y,
            action_kind,
            label,
            timestamp_ms,
        }),
        _ => None,
    }
}

async fn handle_client_text(
    text: &str,
    state: &ServerState,
    gateway: &BrowserGateway,
    path_session_id: &str,
    active: &Arc<AtomicBool>,
    sink: &mut SplitSink<WebSocket, Message>,
) -> Result<(), ()> {
    let raw: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => {
            let _ = send_error(sink, "invalid_request", "malformed browser control frame").await;
            return Ok(());
        }
    };
    let bounds = raw.get("main_window_bounds").and_then(parse_window_bounds);
    let message: ClientToHost = match serde_json::from_value(raw) {
        Ok(message) => message,
        Err(_) => {
            let _ = send_error(sink, "invalid_request", "unknown browser control frame").await;
            return Ok(());
        }
    };
    match message {
        ClientToHost::Subscribe { session_id } => {
            if session_id != path_session_id {
                let _ = send_error(sink, "invalid_request", "session does not match socket").await;
                return Ok(());
            }
            match gateway.service().get_session(&session_id).await {
                Ok(session) => {
                    let lease = gateway
                        .service()
                        .lease_status(&session_id)
                        .await
                        .ok()
                        .and_then(|response| response.lease);
                    let _ = send_json(sink, &HostToClient::Subscribed { session, lease }).await;
                }
                Err(error) => {
                    let _ = send_error(sink, error_code(&error), &error.to_string()).await;
                }
            }
        }
        ClientToHost::Unsubscribe { .. } => {
            active.store(false, Ordering::Release);
            let _ = send_json(
                sink,
                &HostToClient::ScreencastState {
                    session_id: path_session_id.to_owned(),
                    active: false,
                    max_width: None,
                    max_height: None,
                },
            )
            .await;
        }
        ClientToHost::Ping => {
            let _ = send_json(
                sink,
                &HostToClient::Pong {
                    server_time: braid_core::now_ms(),
                },
            )
            .await;
        }
        ClientToHost::TakeControl {
            session_id,
            actor_id,
        } => {
            if session_id != path_session_id {
                let _ = send_error(sink, "invalid_request", "session does not match socket").await;
                return Ok(());
            }
            match gateway
                .service()
                .takeover(&session_id, &BrowserTakeoverRequest { actor_id })
                .await
            {
                Ok(response) => {
                    let _ = send_json(
                        sink,
                        &HostToClient::LeaseChanged {
                            session_id,
                            lease: response.lease,
                        },
                    )
                    .await;
                }
                Err(error) => {
                    let _ = send_error(sink, error_code(&error), &error.to_string()).await;
                }
            }
        }
        ClientToHost::ReturnControl { session_id } => {
            if session_id != path_session_id {
                let _ = send_error(sink, "invalid_request", "session does not match socket").await;
                return Ok(());
            }
            match gateway
                .service()
                .release_control(
                    &session_id,
                    &BrowserReleaseControlRequest { actor_id: None },
                )
                .await
            {
                Ok(response) => {
                    let _ = send_json(
                        sink,
                        &HostToClient::LeaseChanged {
                            session_id,
                            lease: response.lease,
                        },
                    )
                    .await;
                }
                Err(error) => {
                    let _ = send_error(sink, error_code(&error), &error.to_string()).await;
                }
            }
        }
        ClientToHost::OpenNativeWindow { session_id } => {
            if session_id != path_session_id {
                let _ = send_error(sink, "invalid_request", "session does not match socket").await;
                return Ok(());
            }
            if let Err(error) = gateway
                .service()
                .open_native_window(&session_id, bounds)
                .await
            {
                let _ = send_error(sink, error_code(&error), &error.to_string()).await;
            }
        }
        ClientToHost::StartScreencast {
            session_id,
            max_width,
            max_height,
            max_fps,
            dpr_x100,
        } => {
            if session_id != path_session_id {
                let _ = send_error(sink, "invalid_request", "session does not match socket").await;
                return Ok(());
            }
            let width = max_width
                .unwrap_or(DEFAULT_SCREENCAST_WIDTH)
                .clamp(1, MAX_SCREENCAST_WIDTH);
            let height = max_height
                .unwrap_or(DEFAULT_SCREENCAST_HEIGHT)
                .clamp(1, MAX_SCREENCAST_HEIGHT);
            let config = ScreencastConfig {
                max_width: width,
                max_height: height,
                max_fps: max_fps.unwrap_or(DEFAULT_SCREENCAST_FPS).clamp(1, 30),
                dpr_x100: dpr_x100.unwrap_or(100).clamp(100, 300),
                ..ScreencastConfig::default()
            };
            // Frames can start arriving before `start_screencast` resolves, so opt in first and
            // roll back if Chrome rejects the command.
            active.store(true, Ordering::Release);
            match gateway
                .service()
                .start_screencast(&session_id, &config)
                .await
            {
                Ok(()) => {
                    let _ = send_json(
                        sink,
                        &HostToClient::ScreencastState {
                            session_id,
                            active: true,
                            max_width: Some(width),
                            max_height: Some(height),
                        },
                    )
                    .await;
                }
                Err(error) => {
                    active.store(false, Ordering::Release);
                    let _ = send_error(sink, error_code(&error), &error.to_string()).await;
                }
            }
        }
        ClientToHost::StopScreencast { session_id } => {
            if session_id != path_session_id {
                let _ = send_error(sink, "invalid_request", "session does not match socket").await;
                return Ok(());
            }
            active.store(false, Ordering::Release);
            let _ = gateway.service().stop_screencast(&session_id).await;
            let _ = send_json(
                sink,
                &HostToClient::ScreencastState {
                    session_id,
                    active: false,
                    max_width: None,
                    max_height: None,
                },
            )
            .await;
        }
        ClientToHost::Input { session_id, event } => {
            if session_id != path_session_id {
                let _ = send_error(sink, "invalid_request", "session does not match socket").await;
                return Ok(());
            }
            if matches!(event, BrowserInputEvent::Unknown) {
                let _ = send_error(sink, "invalid_request", "unknown input event").await;
                return Ok(());
            }
            if let Err(error) = gateway
                .service()
                .input_event(&session_id, &event, "human")
                .await
            {
                let _ = send_error(sink, error_code(&error), &error.to_string()).await;
            }
        }
        ClientToHost::Unknown => {
            let _ = send_error(sink, "invalid_request", "unknown browser control frame").await;
        }
    }
    let _ = state;
    Ok(())
}

fn error_code(error: &braid_browser::BrowserError) -> &'static str {
    error.code().as_str()
}

async fn send_error(
    sink: &mut SplitSink<WebSocket, Message>,
    code: &str,
    message: &str,
) -> Result<(), ()> {
    send_json(
        sink,
        &HostToClient::Error {
            code: code.to_owned(),
            message: message.to_owned(),
        },
    )
    .await
}

async fn send_json(
    sink: &mut SplitSink<WebSocket, Message>,
    message: &HostToClient,
) -> Result<(), ()> {
    let text = serde_json::to_string(message).map_err(|_| ())?;
    sink.send(Message::Text(text.into())).await.map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use braid_browser::{
        BrowserDiscovery, BrowserDiscoveryConfig, BrowserService, BrowserServiceConfig,
        ChromiumEngine, ChromiumEngineConfig,
    };
    use braid_core::storage::{Storage, StorageConfig};
    use braid_protocol::browser::{BrowserActionKind, HostToClient};
    use braid_protocol::domain::ServerEvent;

    use super::host_event_for_session;
    use crate::mcp::BrowserGateway;

    #[tokio::test]
    async fn host_event_for_session_forwards_matching_agent_cursor_only() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = Storage::open(StorageConfig {
            data_dir: dir.path().join("data"),
            read_timeout: Duration::from_secs(5),
            receipt_ttl: Duration::from_secs(3600),
        })
        .await
        .expect("storage opens");
        let engine = ChromiumEngine::new(ChromiumEngineConfig::default());
        let service = Arc::new(BrowserService::new(
            storage.clone(),
            Arc::new(engine.clone()),
            BrowserDiscovery::new(BrowserDiscoveryConfig {
                custom_path: None,
                cft_root: dir.path().join("cft"),
            }),
            BrowserServiceConfig::default(),
        ));
        let gateway = BrowserGateway::with_service(service, engine, storage);

        let matching = host_event_for_session(
            &gateway,
            "session-1",
            ServerEvent::BrowserAgentCursor {
                session_id: "session-1".to_owned(),
                x: 200.0,
                y: 350.5,
                action_kind: Some(BrowserActionKind::Click),
                label: Some("Click e2".to_owned()),
                timestamp_ms: 1_700_000_000_000,
            },
        )
        .await;
        assert_eq!(
            matching,
            Some(HostToClient::AgentCursor {
                session_id: "session-1".to_owned(),
                x: 200.0,
                y: 350.5,
                action_kind: Some(BrowserActionKind::Click),
                label: Some("Click e2".to_owned()),
                timestamp_ms: 1_700_000_000_000,
            })
        );

        let other = host_event_for_session(
            &gateway,
            "session-1",
            ServerEvent::BrowserAgentCursor {
                session_id: "session-2".to_owned(),
                x: 10.0,
                y: 20.0,
                action_kind: Some(BrowserActionKind::Hover),
                label: Some("Hover".to_owned()),
                timestamp_ms: 1_700_000_000_001,
            },
        )
        .await;
        assert_eq!(other, None);
    }
}
