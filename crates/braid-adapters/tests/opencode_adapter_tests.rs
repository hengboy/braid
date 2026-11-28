//! Behavior tests for the native OpenCode v2 adapter against an offline HTTP+SSE mock server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use braid_adapters::opencode::OpenCodeAdapter;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, TurnContext, UserInputAnswers};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, InteractionMode, PermissionMode,
    ToolCallStatus, UserMessage,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::JoinHandle;

fn ctx(dir: &Path, session: Option<&str>) -> TurnContext {
    TurnContext {
        thread_id: "thread-test".to_owned(),
        turn_id: "turn-test".to_owned(),
        provider_session_id: session.map(str::to_owned),
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "opencode-fake".to_owned(),
        reasoning_effort: Some("high".to_owned()),
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.to_path_buf(),
        env: Vec::new(),
        resolved_attachments: vec![],
    }
}

/// Minimal RFC 4648 encoder so the harness can check Basic credentials without another dependency.
fn basic_header(password: &str) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let raw = format!("opencode:{password}");
    let bytes = raw.as_bytes();
    let mut out = String::new();
    let mut index = 0;
    while index < bytes.len() {
        let a = bytes[index] as u32;
        let b = bytes.get(index + 1).copied().unwrap_or(0) as u32;
        let c = bytes.get(index + 2).copied().unwrap_or(0) as u32;
        let packed = (a << 16) | (b << 8) | c;
        out.push(TABLE[((packed >> 18) & 63) as usize] as char);
        out.push(TABLE[((packed >> 12) & 63) as usize] as char);
        out.push(if index + 1 < bytes.len() {
            TABLE[((packed >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if index + 2 < bytes.len() {
            TABLE[(packed & 63) as usize] as char
        } else {
            '='
        });
        index += 3;
    }
    format!("Basic {out}")
}

#[derive(Clone, Debug)]
struct Recorded {
    method: &'static str,
    path: String,
    auth: Option<String>,
    body: String,
}

#[derive(Clone)]
struct MockState {
    expected_auth: String,
    connected: Arc<AtomicBool>,
    fail_reply: Arc<AtomicBool>,
    events: broadcast::Sender<String>,
    requests: Arc<Mutex<Vec<Recorded>>>,
    script: Arc<Mutex<Vec<String>>>,
    recovered: Arc<Mutex<String>>,
}

fn auth_ok(state: &MockState, headers: &HeaderMap) -> bool {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(state.expected_auth.as_str())
}

async fn record(
    state: &MockState,
    headers: &HeaderMap,
    method: &'static str,
    path: String,
    body: String,
) {
    state.requests.lock().await.push(Recorded {
        method,
        path,
        auth: headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body,
    });
}

async fn event_stream(State(state): State<MockState>, headers: HeaderMap) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    state.connected.store(true, Ordering::SeqCst);
    let receiver = state.events.subscribe();
    let initial = futures_util::stream::once(async {
        Ok::<_, std::convert::Infallible>(Event::default().data(r#"{"type":"server.connected"}"#))
    });
    let follow = futures_util::stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(message) if message == "__close__" => return None,
                Ok(message) => {
                    return Some((
                        Ok::<_, std::convert::Infallible>(Event::default().data(message)),
                        receiver,
                    ));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Sse::new(initial.chain(follow)).into_response()
}

async fn create_session(State(state): State<MockState>, headers: HeaderMap) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "POST",
        "/api/session".into(),
        String::new(),
    )
    .await;
    Json(json!({ "id": "session-1" })).into_response()
}

async fn prompt(
    State(state): State<MockState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "POST",
        format!("/api/session/{id}/prompt"),
        body,
    )
    .await;
    if !state.connected.load(Ordering::SeqCst) {
        return (StatusCode::CONFLICT, "event stream not connected").into_response();
    }
    let script = state.script.lock().await.clone();
    for event in script {
        let _ = state.events.send(event);
    }
    Json(json!({ "ok": true })).into_response()
}

async fn permission_reply(
    State(state): State<MockState>,
    AxumPath((id, request_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "POST",
        format!("/api/session/{id}/permission/{request_id}/reply"),
        body,
    )
    .await;
    if state.fail_reply.load(Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    StatusCode::OK.into_response()
}

async fn form_reply(
    State(state): State<MockState>,
    AxumPath((id, form_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "POST",
        format!("/api/session/{id}/form/{form_id}/reply"),
        body,
    )
    .await;
    StatusCode::OK.into_response()
}

async fn interrupt(
    State(state): State<MockState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "POST",
        format!("/api/session/{id}/interrupt"),
        String::new(),
    )
    .await;
    StatusCode::OK.into_response()
}

async fn fork(
    State(state): State<MockState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "POST",
        format!("/api/session/{id}/fork"),
        String::new(),
    )
    .await;
    Json(json!({ "session_id": "session-fork" })).into_response()
}

async fn message(
    State(state): State<MockState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "GET",
        format!("/api/session/{id}/message"),
        String::new(),
    )
    .await;
    let text = state.recovered.lock().await.clone();
    Json(json!({
        "messages": [{ "role": "assistant", "parts": [{ "type": "text", "text": text }] }]
    }))
    .into_response()
}

struct MockServer {
    url: String,
    state: MockState,
    task: JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_mock(password: &str, script: Vec<String>, recovered: &str) -> MockServer {
    let state = MockState {
        expected_auth: basic_header(password),
        connected: Arc::new(AtomicBool::new(false)),
        fail_reply: Arc::new(AtomicBool::new(false)),
        events: broadcast::channel(256).0,
        requests: Arc::new(Mutex::new(Vec::new())),
        script: Arc::new(Mutex::new(script)),
        recovered: Arc::new(Mutex::new(recovered.to_owned())),
    };
    let app = Router::new()
        .route("/api/event", get(event_stream))
        .route("/api/session", post(create_session))
        .route("/api/session/{id}/prompt", post(prompt))
        .route(
            "/api/session/{id}/permission/{request_id}/reply",
            post(permission_reply),
        )
        .route("/api/session/{id}/form/{form_id}/reply", post(form_reply))
        .route("/api/session/{id}/interrupt", post(interrupt))
        .route("/api/session/{id}/fork", post(fork))
        .route("/api/session/{id}/message", get(message))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock server on loopback");
    let address = listener.local_addr().expect("mock server address");
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .await
            .expect("mock server should serve");
    });
    MockServer {
        url: format!("http://{address}"),
        state,
        task,
    }
}

fn permission(request_id: &str) -> String {
    json!({
        "type": "permission.asked",
        "session_id": "session-1",
        "request_id": request_id,
        "tool_name": "bash",
        "command": "ls",
        "payload": {},
    })
    .to_string()
}

fn decision_of(body: &str) -> String {
    match serde_json::from_str::<Value>(body).unwrap_or(Value::Null) {
        Value::String(value) => value,
        Value::Object(map) => map
            .values()
            .find_map(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

async fn collect_to_completion(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
) -> Vec<NormalizedAgentEvent> {
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let Some(event) = rx.recv().await else { break };
            let terminal = matches!(
                &event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
                    | NormalizedAgentEvent::AuthRequired { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("turn should reach a terminal event before timeout");
    events
}

async fn wait_started(rx: &mut mpsc::Receiver<NormalizedAgentEvent>) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnStarted {
                    provider_session_id: Some(id),
                }) => return id,
                Some(_) => {}
                None => panic!("event stream closed before TurnStarted"),
            }
        }
    })
    .await
    .expect("TurnStarted should carry a session id")
}

#[tokio::test]
async fn attached_turn_streams_text_reasoning_tools_and_usage_with_basic_auth() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","session_id":"session-1","text":"hello"}).to_string(),
            json!({"type":"session.reasoning.delta","session_id":"session-1","text":"thinking"}).to_string(),
            json!({"type":"session.tool.started","session_id":"session-1","tool_call_id":"tool-1","name":"bash","input":{"command":"ls"}}).to_string(),
            json!({"type":"session.tool.output","session_id":"session-1","tool_call_id":"tool-1","chunk":"out"}).to_string(),
            json!({"type":"session.tool.completed","session_id":"session-1","tool_call_id":"tool-1","status":"completed","output_preview":"done"}).to_string(),
            json!({"type":"session.execution.completed","session_id":"session-1","usage":{"input_tokens":10,"output_tokens":20}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    assert_eq!(adapter.provider_id(), "opencode");

    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnStarted { provider_session_id: Some(id) } if id == "session-1"
        )),
        "TurnStarted with created session id missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text } if text == "hello"
        )),
        "text delta missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ReasoningDelta { text } if text == "thinking"
        )),
        "reasoning delta missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolStarted { tool_call_id, name, input }
                if tool_call_id == "tool-1" && name == "bash" && input["command"] == json!("ls")
        )),
        "tool start missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolOutput { tool_call_id, chunk }
                if tool_call_id == "tool-1" && chunk == "out"
        )),
        "tool output missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolCompleted { tool_call_id, status, output_preview }
                if tool_call_id == "tool-1"
                    && *status == ToolCallStatus::Completed
                    && output_preview.as_deref() == Some("done")
        )),
        "tool completion missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { usage: Some(usage) }
                if usage.input_tokens == 10 && usage.output_tokens == 20
        )),
        "TurnCompleted with usage missing: {events:?}"
    );

    let requests = server.state.requests.lock().await;
    assert!(!requests.is_empty(), "no requests reached the mock server");
    for request in requests.iter() {
        assert_eq!(
            request.auth.as_deref(),
            Some(server.state.expected_auth.as_str()),
            "Basic auth missing on {} {}: {request:?}",
            request.method,
            request.path
        );
    }
    let prompt = requests
        .iter()
        .find(|request| request.path.ends_with("/prompt"))
        .expect("prompt request should be recorded");
    assert!(
        prompt.body.contains("hello"),
        "prompt body should carry the turn text: {}",
        prompt.body
    );
}

#[tokio::test]
async fn approvals_and_forms_reply_to_the_correct_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            permission("perm-1"),
            permission("perm-2"),
            permission("perm-3"),
            json!({"type":"form.created","session_id":"session-1","request_id":"form-1","payload":{"questions":[{"question":"name"}]}}).to_string(),
            json!({"type":"session.execution.completed","session_id":"session-1","usage":{"input_tokens":1,"output_tokens":2}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start approval turn");

    let mut handled = 0usize;
    tokio::time::timeout(Duration::from_secs(5), async {
        while handled < 4 {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested {
                    request_id,
                    kind,
                    request,
                }) => {
                    match request_id.as_str() {
                        "perm-1" | "perm-2" | "perm-3" => {
                            assert_eq!(kind, ApprovalKind::ToolApproval);
                            assert_eq!(request.tool_name.as_deref(), Some("bash"));
                            assert_eq!(request.command.as_deref(), Some("ls"));
                            let decision = match request_id.as_str() {
                                "perm-1" => ApprovalDecision {
                                    outcome: ApprovalOutcome::Approved,
                                    ..Default::default()
                                },
                                "perm-2" => ApprovalDecision {
                                    outcome: ApprovalOutcome::Denied,
                                    ..Default::default()
                                },
                                _ => ApprovalDecision {
                                    outcome: ApprovalOutcome::Approved,
                                    modified_input: Some(json!("always")),
                                    ..Default::default()
                                },
                            };
                            adapter
                                .respond_approval(&handle, &request_id, decision)
                                .await
                                .expect("respond approval");
                        }
                        "form-1" => {
                            assert_eq!(kind, ApprovalKind::UserInputQuestion);
                            assert_eq!(request.payload["questions"][0]["question"], json!("name"));
                            adapter
                                .respond_user_input(
                                    &handle,
                                    &request_id,
                                    UserInputAnswers {
                                        answers: vec!["Alice".into()],
                                    },
                                )
                                .await
                                .expect("respond user input");
                        }
                        other => panic!("unexpected approval request id: {other}"),
                    }
                    handled += 1;
                }
                Some(_) => {}
                None => panic!("event stream closed before all approvals were handled"),
            }
        }
    })
    .await
    .expect("approvals and form should arrive within the timeout");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let reply = |request_id: &str| -> String {
        requests
            .iter()
            .find(|entry| {
                entry.path == format!("/api/session/session-1/permission/{request_id}/reply")
            })
            .unwrap_or_else(|| panic!("permission reply for {request_id} not recorded"))
            .body
            .clone()
    };
    assert_eq!(decision_of(&reply("perm-1")), "once");
    assert_eq!(decision_of(&reply("perm-2")), "reject");
    assert_eq!(decision_of(&reply("perm-3")), "always");
    let form = requests
        .iter()
        .find(|entry| entry.path == "/api/session/session-1/form/form-1/reply")
        .expect("form reply should be recorded");
    let body: Value = serde_json::from_str(&form.body).expect("form reply body should be JSON");
    assert_eq!(body["answers"], json!(["Alice"]));
}

#[tokio::test]
async fn fork_returns_new_session_and_cancel_posts_interrupt_without_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","session_id":"session-1","text":"partial"})
                .to_string(),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let forked = adapter
        .fork_session("session-1")
        .await
        .expect("fork session");
    assert_eq!(forked, "session-fork");

    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start cancel turn");
    let _session_id = wait_started(&mut rx).await;
    adapter.cancel(&handle).await.expect("cancel turn");

    let mut saw_completion = false;
    let _ = tokio::time::timeout(Duration::from_millis(400), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, NormalizedAgentEvent::TurnCompleted { .. }) {
                saw_completion = true;
                break;
            }
        }
    })
    .await;
    assert!(
        !saw_completion,
        "cancelled turn must not emit TurnCompleted"
    );

    let requests = server.state.requests.lock().await;
    assert!(
        requests
            .iter()
            .any(|entry| entry.path == "/api/session/session-1/fork"),
        "fork path was not posted: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .any(|entry| entry.path == "/api/session/session-1/interrupt"),
        "interrupt path was not posted: {requests:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn managed_mode_parses_stdout_and_close_session_terminates_child() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![
            json!({"type":"session.text.delta","session_id":"session-1","text":"hello"}).to_string(),
            json!({"type":"session.execution.completed","session_id":"session-1","usage":{"input_tokens":10,"output_tokens":20}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("terminated.marker");
    let executable: PathBuf = dir.path().join("fake-opencode.sh");
    let script = format!(
        r#"#!/bin/sh
trap 'printf x > "{marker}"; exit 0' TERM INT
printf 'server listening on {url}\n'
printf 'server password managed-pass\n'
while :; do sleep 1; done
"#,
        marker = marker.display(),
        url = server.url.clone(),
    );
    std::fs::write(&executable, script).expect("write fake managed executable");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
        .expect("make fake executable runnable");

    let adapter = OpenCodeAdapter::new().with_executable(executable);
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start managed turn");
    let events = collect_to_completion(&mut rx).await;
    let session_id = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some(id),
            } => Some(id.clone()),
            _ => None,
        })
        .expect("managed turn should report its session id");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "managed turn did not complete: {events:?}"
    );
    let expected_auth = basic_header("managed-pass");
    for request in server.state.requests.lock().await.iter() {
        assert_eq!(
            request.auth.as_deref(),
            Some(expected_auth.as_str()),
            "managed request did not use the parsed password for auth: {request:?}"
        );
    }

    adapter
        .close_session(&session_id)
        .await
        .expect("close managed session");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("child should terminate and write the marker within 2s");
}

#[tokio::test]
async fn sse_disconnect_reconciles_final_text_from_message_route() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","session_id":"session-1","text":"hello"})
                .to_string(),
            "__close__".to_owned(),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start reconciliation turn");
    let events = collect_to_completion(&mut rx).await;
    let texts: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"hello"),
        "streamed delta missing: {events:?}"
    );
    assert!(
        texts.contains(&"recovered final"),
        "reconciled final text missing: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn did not complete after reconciliation: {events:?}"
    );
    let requests = server.state.requests.lock().await;
    assert!(
        requests.iter().any(|entry| {
            entry.method == "GET" && entry.path == "/api/session/session-1/message"
        }),
        "message reconciliation route was not called: {requests:?}"
    );
}

#[tokio::test]
async fn usage_updated_before_completion_is_reflected_in_turn_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    // The completion frame deliberately omits usage: the only token accounting available is the
    // running `session.usage.updated` frame published just before it.
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.usage.updated","session_id":"session-1","usage":{"input_tokens":11,"output_tokens":22}}).to_string(),
            json!({"type":"session.execution.completed","session_id":"session-1"}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start usage turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { usage: Some(usage) }
                if usage.input_tokens == 11 && usage.output_tokens == 22
        )),
        "TurnCompleted should carry the latest usage.updated tokens: {events:?}"
    );
}

#[tokio::test]
async fn stalled_event_stream_fails_turn_without_terminating_the_shared_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Empty script: the mock sends `server.connected` then stays silent for the first turn.
    let server = start_mock("secret", vec![], "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_watchdog_timeouts(
            Duration::from_millis(200),
            Duration::from_secs(2),
            Duration::from_secs(2),
        );

    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start stalled turn");
    let error_code = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnFailed { error_code, .. }) => break error_code,
                Some(_) => {}
                None => panic!("stalled turn event stream closed before a failure event"),
            }
        }
    })
    .await
    .expect("streaming watchdog should fail the stalled turn within the bound");
    assert_eq!(error_code, "streaming_timeout", "unexpected failure code");
    assert!(
        !server.task.is_finished(),
        "watchdog must not terminate the attached mock server"
    );

    // The same server still serves a later turn once it produces a completion frame.
    *server.state.script.lock().await = vec![
        json!({
            "type": "session.execution.completed",
            "session_id": "session-1",
            "usage": {"input_tokens": 1, "output_tokens": 2},
        })
        .to_string(),
    ];
    let (tx2, mut rx2) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx2)
        .await
        .expect("second turn should start on the same server");
    let events = collect_to_completion(&mut rx2).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "second turn should complete on the shared server: {events:?}"
    );
}

#[tokio::test]
async fn failed_permission_reply_resumes_watchdog_and_fails_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", vec![permission("perm-1")], "recovered final").await;
    server.state.fail_reply.store(true, Ordering::SeqCst);
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_watchdog_timeouts(
            Duration::from_millis(200),
            Duration::from_secs(2),
            Duration::from_secs(2),
        );

    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start approval turn");
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested { request_id, .. }) => {
                    assert_eq!(request_id, "perm-1");
                    break;
                }
                Some(_) => {}
                None => panic!("stream closed before the approval request"),
            }
        }
    })
    .await
    .expect("approval request should arrive");

    let reply = adapter
        .respond_approval(
            &handle,
            "perm-1",
            ApprovalDecision {
                outcome: ApprovalOutcome::Approved,
                ..Default::default()
            },
        )
        .await;
    assert!(
        reply.is_err(),
        "HTTP 500 permission reply should surface an error"
    );

    let terminal = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnFailed { error_code, .. }) => break error_code,
                Some(_) => {}
                None => break "channel closed".to_owned(),
            }
        }
    })
    .await
    .expect("a failed permission reply must end the turn instead of waiting forever");
    assert!(
        terminal == "streaming_timeout" || terminal == "channel closed",
        "unexpected terminal outcome: {terminal}"
    );
    assert!(
        !server.task.is_finished(),
        "the watchdog must not stop the shared mock server"
    );
}
