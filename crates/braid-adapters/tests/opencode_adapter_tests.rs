//! Behavior tests for the native OpenCode v2 adapter against an offline HTTP+SSE mock server.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header::AUTHORIZATION};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use braid_adapters::acp::browser_mcp::{
    self, BrowserMcpAccess, BrowserMcpBinding, BrowserMcpProvider,
};
use braid_adapters::opencode::OpenCodeAdapter;
use braid_core::config::OpenCodeMcpPolicy;
use braid_core::ports::{
    LightweightKind, LightweightRequest, NormalizedAgentEvent, ProviderAdapter, ResolvedAttachment,
    TurnContext, UserInputAnswers, WaitOutcome,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, BackgroundTaskSource, BackgroundTaskStatus,
    BackgroundTaskSummary, InteractionMode, PermissionMode, SubagentItemKind, SubagentStatus,
    ToolCallStatus, TurnWaitKind, UserMessage,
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
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: false,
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
    catalog: Arc<Mutex<Value>>,
    catalog_sequence: Arc<Mutex<VecDeque<Value>>>,
    fail_catalog: Arc<AtomicBool>,
    /// Absent until configured: the registered route then answers 404.
    provider: Arc<Mutex<Option<Value>>>,
    /// Counts how many `/api/model` requests have been recorded.
    model_reads: Arc<AtomicUsize>,
    /// When configured, `/api/provider` returns this snapshot once `model_reads >= threshold`.
    provider_after_model_reads: Arc<Mutex<Option<(usize, Value)>>>,
    /// Optional sequence of custom `POST /api/session/{id}/prompt` JSON responses.
    prompt_responses: Arc<Mutex<VecDeque<Value>>>,
    /// Optional sequence of custom `POST /api/session/{id}/interrupt` JSON responses.
    interrupt_responses: Arc<Mutex<VecDeque<Value>>>,
    /// Per-session status overrides for `POST /api/session/{id}/interrupt`.
    interrupt_failures: Arc<Mutex<HashMap<String, StatusCode>>>,
    /// Status override for `POST /api/experimental/job/{id}/cancel`; absent means 200.
    job_cancel_failure: Arc<Mutex<Option<StatusCode>>>,
    /// Title a `GET /api/session/{id}` answers with; absent until configured, so the route 404s.
    session_title: Arc<Mutex<Option<String>>>,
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

async fn create_session(
    State(state): State<MockState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&state, &headers, "POST", "/api/session".into(), body).await;
    Json(json!({ "data": { "id": "session-1" } })).into_response()
}

async fn update_session(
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
        "PATCH",
        format!("/api/session/{id}"),
        body,
    )
    .await;
    StatusCode::NO_CONTENT.into_response()
}

/// Reads one session; a mock with no configured title answers 404 so existing tests keep their
/// behavior.
async fn read_session(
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
        format!("/api/session/{id}"),
        String::new(),
    )
    .await;
    match state.session_title.lock().await.clone() {
        Some(title) => Json(json!({ "data": { "id": id, "title": title } })).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn update_model(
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
        format!("/api/session/{id}/model"),
        body,
    )
    .await;
    StatusCode::NO_CONTENT.into_response()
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
    let response = state
        .prompt_responses
        .lock()
        .await
        .pop_front()
        .unwrap_or_else(|| json!({ "ok": true }));
    Json(response).into_response()
}

async fn command(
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
        format!("/api/session/{id}/command"),
        body,
    )
    .await;
    if !state.connected.load(Ordering::SeqCst) {
        return (StatusCode::CONFLICT, "event stream not connected").into_response();
    }
    for event in state.script.lock().await.clone() {
        let _ = state.events.send(event);
    }
    StatusCode::NO_CONTENT.into_response()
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
    if let Some(status) = state.interrupt_failures.lock().await.get(&id).copied() {
        return status.into_response();
    }
    if let Some(response) = state.interrupt_responses.lock().await.pop_front() {
        return Json(response).into_response();
    }
    StatusCode::OK.into_response()
}

/// Answers `POST /api/experimental/job/{id}/cancel`, recording the request and its path.
async fn job_cancel(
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
        format!("/api/experimental/job/{id}/cancel"),
        String::new(),
    )
    .await;
    match *state.job_cancel_failure.lock().await {
        Some(status) => status.into_response(),
        None => StatusCode::OK.into_response(),
    }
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
        "data": [{
            "id": "msg-1",
            "type": "assistant",
            "time": { "created": 1 },
            "agent": "build",
            "model": { "id": "deepseek-v4.1-flash", "providerID": "gateway" },
            "content": [{ "type": "text", "text": text }],
        }],
        "cursor": { "previous": null, "next": null },
    }))
    .into_response()
}

async fn model_catalog(State(state): State<MockState>, headers: HeaderMap) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&state, &headers, "GET", "/api/model".into(), String::new()).await;
    state.model_reads.fetch_add(1, Ordering::SeqCst);
    if state.fail_catalog.load(Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let sequenced = state.catalog_sequence.lock().await.pop_front();
    let catalog = match sequenced {
        Some(response) => response,
        None => state.catalog.lock().await.clone(),
    };
    Json(catalog).into_response()
}

/// Reports the configured provider snapshot, or 404 when none was configured.
async fn provider_listing(State(state): State<MockState>, headers: HeaderMap) -> Response {
    if !auth_ok(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(
        &state,
        &headers,
        "GET",
        "/api/provider".into(),
        String::new(),
    )
    .await;
    let initial = state.provider.lock().await.clone();
    let settled = state.provider_after_model_reads.lock().await.clone();
    let snapshot = match settled {
        Some((threshold, after)) if state.model_reads.load(Ordering::SeqCst) >= threshold => {
            Some(after)
        }
        _ => initial,
    };
    match snapshot {
        Some(snapshot) => Json(snapshot).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

struct MockServer {
    url: String,
    state: MockState,
    task: JoinHandle<()>,
}

impl MockServer {
    /// Replaces the catalog returned by `GET /api/model` for subsequent reads.
    async fn set_catalog(&self, catalog: Value) {
        *self.state.catalog.lock().await = catalog;
    }

    /// Queues one-off responses ahead of the configured final catalog.
    async fn queue_catalog_responses(&self, responses: Vec<Value>) {
        *self.state.catalog_sequence.lock().await = responses.into();
    }

    /// Makes `GET /api/model` answer with HTTP 500 until the server is dropped.
    fn fail_catalog(&self) {
        self.state.fail_catalog.store(true, Ordering::SeqCst);
    }

    /// Configures the provider snapshot; until called, `GET /api/provider` answers 404.
    async fn set_provider_snapshot(&self, snapshot: Value) {
        *self.state.provider.lock().await = Some(snapshot);
    }

    /// Switches to `after` once the adapter has read the catalog `threshold` times.
    async fn settle_provider_after_model_reads(&self, threshold: usize, after: Value) {
        *self.state.provider_after_model_reads.lock().await = Some((threshold, after));
    }

    /// Sets the title `GET /api/session/{id}` answers with; until called, that route answers 404.
    async fn set_session_title(&self, title: &str) {
        *self.state.session_title.lock().await = Some(title.to_owned());
    }

    /// Pushes one frame onto the shared event stream after the initial script was delivered.
    fn send(&self, event: String) {
        let _ = self.state.events.send(event);
    }

    /// Makes one session's interrupt endpoint answer the given failure status.
    async fn fail_interrupt(&self, session_id: &str, status: StatusCode) {
        self.state
            .interrupt_failures
            .lock()
            .await
            .insert(session_id.to_owned(), status);
    }

    /// Makes the background-job cancel endpoint answer the given failure status.
    async fn fail_job_cancel(&self, status: StatusCode) {
        *self.state.job_cancel_failure.lock().await = Some(status);
    }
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
        catalog: Arc::new(Mutex::new(json!({ "data": [] }))),
        catalog_sequence: Arc::new(Mutex::new(VecDeque::new())),
        fail_catalog: Arc::new(AtomicBool::new(false)),
        provider: Arc::new(Mutex::new(None)),
        model_reads: Arc::new(AtomicUsize::new(0)),
        provider_after_model_reads: Arc::new(Mutex::new(None)),
        prompt_responses: Arc::new(Mutex::new(VecDeque::new())),
        interrupt_responses: Arc::new(Mutex::new(VecDeque::new())),
        interrupt_failures: Arc::new(Mutex::new(HashMap::new())),
        job_cancel_failure: Arc::new(Mutex::new(None)),
        session_title: Arc::new(Mutex::new(None)),
    };
    let app = Router::new()
        .route("/api/event", get(event_stream))
        .route("/api/model", get(model_catalog))
        .route("/api/provider", get(provider_listing))
        .route("/api/session", post(create_session))
        .route("/api/session/{id}", patch(update_session).get(read_session))
        .route("/api/session/{id}/model", post(update_model))
        .route("/api/session/{id}/prompt", post(prompt))
        .route("/api/session/{id}/command", post(command))
        .route(
            "/api/session/{id}/permission/{request_id}/reply",
            post(permission_reply),
        )
        .route("/api/session/{id}/form/{form_id}/reply", post(form_reply))
        .route("/api/session/{id}/interrupt", post(interrupt))
        .route("/api/session/{id}/fork", post(fork))
        .route("/api/experimental/job/{id}/cancel", post(job_cancel))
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
        "data": {
            "id": request_id,
            "sessionID": "session-1",
            "action": "shell",
            "resources": ["ls -la"],
        },
    })
    .to_string()
}

/// Waits for one recorded request, because a bounded side effect may land just after the event that
/// caused it.
async fn wait_for_request(server: &MockServer, method: &str, path: &str) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if server
                .state
                .requests
                .lock()
                .await
                .iter()
                .any(|entry| entry.method == method && entry.path == path)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("`{method} {path}` was never posted to the mock server"));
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
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"hello"}}).to_string(),
            json!({"type":"session.reasoning.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"thinking"}}).to_string(),
            json!({"type":"session.tool.input.started","data":{"sessionID":"session-1","assistantMessageID":"msg-1","id":"tool-1","name":"shell"}}).to_string(),
            json!({"type":"session.tool.called","data":{"sessionID":"session-1","assistantMessageID":"msg-1","id":"tool-1","input":{"command":"ls -la"},"executed":true}}).to_string(),
            json!({"type":"session.tool.success","data":{"sessionID":"session-1","assistantMessageID":"msg-1","id":"tool-1","content":[{"type":"text","text":"done"}],"executed":true}}).to_string(),
            json!({"type":"session.tool.failed","data":{"sessionID":"session-1","assistantMessageID":"msg-1","id":"tool-2","error":{"type":"tool_error","message":"boom"},"executed":true}}).to_string(),
            json!({"type":"session.usage.updated","data":{"sessionID":"session-1","cost":0.0,"tokens":{"input":10,"output":20,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
            NormalizedAgentEvent::TextDelta { text, .. } if text == "hello"
        )),
        "text delta missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ReasoningDelta { text, .. } if text == "thinking"
        )),
        "reasoning delta missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolStarted { tool_call_id, name, .. }
                if tool_call_id == "tool-1" && name == "shell"
        )),
        "tool start missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolInput { tool_call_id, input }
                if tool_call_id == "tool-1" && input["command"] == json!("ls -la")
        )),
        "tool input update missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolCompleted { tool_call_id, status, output_preview, .. }
                if tool_call_id == "tool-1"
                    && *status == ToolCallStatus::Completed
                    && output_preview.as_deref() == Some("done")
        )),
        "tool success completion missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolCompleted { tool_call_id, status, output_preview, .. }
                if tool_call_id == "tool-2"
                    && *status == ToolCallStatus::Failed
                    && output_preview.as_deref() == Some("boom")
        )),
        "tool failure completion missing: {events:?}"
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
async fn foreign_session_delta_is_dropped_while_own_session_delta_is_published() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"other-session","assistantMessageID":"msg-other","ordinal":0,"delta":"foreign"}}).to_string(),
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"hello"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start foreign-session turn");
    let events = collect_to_completion(&mut rx).await;
    let texts: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"hello"),
        "own-session text delta missing: {events:?}"
    );
    assert!(
        !texts.iter().any(|text| text.contains("foreign")),
        "a foreign-session delta leaked into the turn: {events:?}"
    );
}

// The provider generates the thread title itself, so a rename of the active session becomes a
// TitleSuggested event instead of being dropped as an unknown frame type; a sibling rename stays out.
#[tokio::test]
async fn session_renamed_streams_the_provider_title_of_the_active_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.renamed","data":{"sessionID":"other-session","title":"Foreign title"}}).to_string(),
            json!({"type":"session.renamed","data":{"sessionID":"session-1","title":"Native title"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start renamed turn");
    let events = collect_to_completion(&mut rx).await;
    let titles: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TitleSuggested { title } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        titles,
        vec!["Native title"],
        "only the active session's rename may become a title: {events:?}"
    );
}

// A terminal frame on the live stream publishes the provider title before the completion, because
// the runtime stops consuming the turn's channel at its terminal event.
#[tokio::test]
async fn stream_terminal_reads_provider_title_before_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"hello"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    server.set_session_title("Stream title").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start stream-terminal title turn");
    let events = collect_to_completion(&mut rx).await;
    let title_index = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::TitleSuggested { title } if title == "Stream title"
            )
        })
        .unwrap_or_else(|| {
            panic!("the session title was not read at the terminal frame: {events:?}")
        });
    let completion_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .unwrap_or_else(|| panic!("the turn never completed: {events:?}"));
    assert!(
        title_index < completion_index,
        "the terminal title must be published before the turn completes: {events:?}"
    );
}

// A title generated just after the stream closes is still read from the session route, and it is
// published before the turn completes so the thread is renamed with the provider's own title.
#[tokio::test]
async fn late_provider_title_is_read_at_turn_end_before_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"hello"}}).to_string(),
            "__close__".to_owned(),
        ],
        "hello recovered",
    )
    .await;
    server.set_session_title("Late title").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start late-title turn");
    let events = collect_to_completion(&mut rx).await;
    let title_index = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::TitleSuggested { title } if title == "Late title"
            )
        })
        .unwrap_or_else(|| panic!("the session title was not read at turn end: {events:?}"));
    let completion_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .unwrap_or_else(|| panic!("the turn never completed: {events:?}"));
    assert!(
        title_index < completion_index,
        "the late title must be published before the turn completes: {events:?}"
    );
    assert!(
        server
            .state
            .requests
            .lock()
            .await
            .iter()
            .any(|entry| { entry.method == "GET" && entry.path == "/api/session/session-1" }),
        "the session title route was not read"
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
            permission("perm-4"),
            permission("perm-5"),
            json!({"type":"form.created","data":{"form":{"id":"form-1","sessionID":"session-1","title":"Name","fields":[{"key":"name","type":"string"}]}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        while handled < 6 {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested {
                    request_id,
                    kind,
                    request,
                }) => {
                    match request_id.as_str() {
                        "perm-1" | "perm-2" | "perm-3" | "perm-4" | "perm-5" => {
                            assert_eq!(kind, ApprovalKind::ToolApproval);
                            assert_eq!(request.tool_name.as_deref(), Some("shell"));
                            assert_eq!(request.command.as_deref(), Some("ls -la"));
                            let decision = match request_id.as_str() {
                                "perm-1" => ApprovalDecision {
                                    outcome: ApprovalOutcome::Approved,
                                    ..Default::default()
                                },
                                "perm-3" => ApprovalDecision {
                                    outcome: ApprovalOutcome::Approved,
                                    modified_input: Some(json!("always")),
                                    ..Default::default()
                                },
                                "perm-2" => ApprovalDecision {
                                    outcome: ApprovalOutcome::Denied,
                                    ..Default::default()
                                },
                                "perm-4" => ApprovalDecision {
                                    outcome: ApprovalOutcome::Cancelled,
                                    ..Default::default()
                                },
                                _ => ApprovalDecision {
                                    outcome: ApprovalOutcome::Unknown,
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
                            assert_eq!(request.payload["fields"][0]["key"], json!("name"));
                            adapter
                                .respond_user_input(
                                    &handle,
                                    &request_id,
                                    UserInputAnswers::single(vec!["Alice".into()]),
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
    let reply = |request_id: &str| -> Value {
        let body = requests
            .iter()
            .find(|entry| {
                entry.path == format!("/api/session/session-1/permission/{request_id}/reply")
            })
            .unwrap_or_else(|| panic!("permission reply for {request_id} not recorded"))
            .body
            .clone();
        serde_json::from_str(&body).expect("permission reply body should be JSON")
    };
    assert_eq!(reply("perm-1"), json!({"decision":"once"}));
    assert_eq!(reply("perm-2"), json!({"decision":"reject"}));
    assert_eq!(reply("perm-3"), json!({"decision":"always"}));
    assert_eq!(reply("perm-4"), json!({"decision":"reject"}));
    assert_eq!(reply("perm-5"), json!({"decision":"reject"}));
    let form = requests
        .iter()
        .find(|entry| entry.path == "/api/session/session-1/form/form-1/reply")
        .expect("form reply should be recorded");
    let body: Value = serde_json::from_str(&form.body).expect("form reply body should be JSON");
    assert_eq!(body, json!({"answer":{"name":"Alice"}}));
}

#[tokio::test]
async fn approval_and_form_replies_use_v2_decision_and_answer_bodies() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            permission("perm-1"),
            json!({"type":"form.created","data":{"form":{"id":"form-1","sessionID":"session-1","title":"Name","fields":[{"key":"name","type":"string"}]}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start reply-shape turn");

    // This slice checks only the reply bodies; the nested request ids and fields are asserted by
    // the event-translation test above. Reply with fixed ids so the bodies are recorded regardless
    // of how the current adapter reads the nested frame.
    let mut seen = 0usize;
    tokio::time::timeout(Duration::from_secs(5), async {
        while seen < 2 {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested { kind, .. }) => {
                    match kind {
                        ApprovalKind::ToolApproval => {
                            adapter
                                .respond_approval(
                                    &handle,
                                    "perm-1",
                                    ApprovalDecision {
                                        outcome: ApprovalOutcome::Approved,
                                        ..Default::default()
                                    },
                                )
                                .await
                                .expect("respond approval");
                        }
                        ApprovalKind::UserInputQuestion => {
                            adapter
                                .respond_user_input(
                                    &handle,
                                    "form-1",
                                    UserInputAnswers::single(vec!["Alice".into()]),
                                )
                                .await
                                .expect("respond user input");
                        }
                        ApprovalKind::Unknown => {}
                    }
                    seen += 1;
                }
                Some(_) => {}
                None => panic!("event stream closed before both requests arrived"),
            }
        }
    })
    .await
    .expect("permission and form requests should arrive within the timeout");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let permission = requests
        .iter()
        .find(|entry| entry.path == "/api/session/session-1/permission/perm-1/reply")
        .expect("permission reply should be recorded");
    let permission_body: Value =
        serde_json::from_str(&permission.body).expect("reply body should be JSON");
    let form = requests
        .iter()
        .find(|entry| entry.path == "/api/session/session-1/form/form-1/reply")
        .unwrap_or_else(|| panic!("form reply should be recorded: {requests:?}"));
    let form_body: Value =
        serde_json::from_str(&form.body).expect("form reply body should be JSON");
    assert_eq!(
        (permission_body, form_body),
        (
            json!({"decision":"once"}),
            json!({"answer":{"name":"Alice"}})
        ),
        "v2 replies must use decision and answer bodies"
    );
}

// REQ-014 / AC-019: the ordered answers the supervisor extracts reach the OpenCode form-reply
// body mapped positionally onto the recorded field keys, not onto sorted or invented keys.
#[tokio::test]
async fn two_field_form_reply_maps_ordered_answers_to_recorded_field_keys() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"form.created","data":{"form":{"id":"form-2","sessionID":"session-1","title":"Release","fields":[{"key":"zeta","type":"string"},{"key":"alpha","type":"string"}]}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start two-field form turn");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested {
                    request_id,
                    kind,
                    request,
                }) => {
                    assert_eq!(kind, ApprovalKind::UserInputQuestion);
                    let keys: Vec<&str> = request.payload["fields"]
                        .as_array()
                        .expect("form fields")
                        .iter()
                        .filter_map(|field| field["key"].as_str())
                        .collect();
                    assert_eq!(
                        keys,
                        vec!["zeta", "alpha"],
                        "the form keeps its recorded field order"
                    );
                    adapter
                        .respond_user_input(
                            &handle,
                            &request_id,
                            UserInputAnswers::single(vec![
                                "first answer".into(),
                                "second answer".into(),
                            ]),
                        )
                        .await
                        .expect("respond with both answers");
                    break;
                }
                Some(_) => {}
                None => panic!("event stream closed before the form request"),
            }
        }
    })
    .await
    .expect("the form request should arrive within the timeout");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let form = requests
        .iter()
        .find(|entry| entry.path == "/api/session/session-1/form/form-2/reply")
        .unwrap_or_else(|| panic!("form reply should be recorded: {requests:?}"));
    let body: Value = serde_json::from_str(&form.body).expect("form reply body should be JSON");
    let answer = body["answer"]
        .as_object()
        .unwrap_or_else(|| panic!("form reply must carry an answer object: {body}"));
    assert_eq!(answer.len(), 2, "one answer per field: {body}");
    assert_eq!(
        answer.get("zeta"),
        Some(&json!("first answer")),
        "the first submitted answer maps to the first recorded field: {body}"
    );
    assert_eq!(
        answer.get("alpha"),
        Some(&json!("second answer")),
        "the second submitted answer maps to the second recorded field: {body}"
    );
}

// The v2 server validates each answer against the field's declared type, so a multiselect answer
// must be an array and an integer, number or boolean answer must not arrive as a string.
#[tokio::test]
async fn form_reply_encodes_each_answer_as_its_field_type() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"form.created","data":{"form":{"id":"form-3","sessionID":"session-1","title":"Release","fields":[{"key":"scope","type":"multiselect"},{"key":"tags","type":"multiselect","required":false},{"key":"count","type":"integer"},{"key":"ratio","type":"number"},{"key":"publish","type":"boolean"},{"key":"name","type":"string"}]}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start typed form turn");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested {
                    request_id, kind, ..
                }) => {
                    assert_eq!(kind, ApprovalKind::UserInputQuestion);
                    adapter
                        .respond_user_input(
                            &handle,
                            &request_id,
                            UserInputAnswers {
                                answers: vec![
                                    "both".into(),
                                    " ".into(),
                                    "3".into(),
                                    "0.5".into(),
                                    "true".into(),
                                    "Alice".into(),
                                ],
                                groups: vec![
                                    vec!["both".into(), "each".into()],
                                    vec![],
                                    vec!["3".into()],
                                    vec!["0.5".into()],
                                    vec!["true".into()],
                                    vec!["Alice".into()],
                                ],
                            },
                        )
                        .await
                        .expect("respond with typed answers");
                    break;
                }
                Some(_) => {}
                None => panic!("event stream closed before the form request"),
            }
        }
    })
    .await
    .expect("the form request should arrive within the timeout");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let form = requests
        .iter()
        .find(|entry| entry.path == "/api/session/session-1/form/form-3/reply")
        .unwrap_or_else(|| panic!("form reply should be recorded: {requests:?}"));
    let body: Value = serde_json::from_str(&form.body).expect("form reply body should be JSON");
    assert_eq!(
        body,
        json!({
            "answer": {
                "scope": ["both", "each"],
                "tags": [],
                "count": 3,
                "ratio": 0.5,
                "publish": true,
                "name": "Alice"
            }
        })
    );
}

#[tokio::test]
async fn child_form_surfaces_as_a_child_question_and_replies_to_the_child_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called(
                "tool-task-1",
                json!({ "prompt": "Inspect the repo", "description": "Explore the repo" }),
            ),
            child_session_created(),
            json!({
                "type": "form.created",
                "data": {
                    "form": {
                        "id": "form-child",
                        "sessionID": "session-child",
                        "title": "Scope",
                        "fields": [{
                            "key": "name",
                            "type": "multiselect",
                            "options": [
                                { "value": "a", "label": "A" },
                                { "value": "b", "label": "B" }
                            ]
                        }]
                    }
                }
            })
            .to_string(),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start child form turn");

    let mut request = None;
    tokio::time::timeout(Duration::from_secs(5), async {
        while request.is_none() {
            match rx.recv().await {
                Some(event @ NormalizedAgentEvent::ChildApprovalRequested { .. }) => {
                    request = Some(event)
                }
                Some(_) => {}
                None => panic!("event stream closed before the child form"),
            }
        }
    })
    .await
    .expect("child form approval should arrive");
    match request.expect("child approval captured") {
        NormalizedAgentEvent::ChildApprovalRequested {
            subagent_id,
            request_id,
            kind,
            request,
        } => {
            assert_eq!(subagent_id, "session-child");
            assert_eq!(request_id, "form-child");
            assert_eq!(kind, ApprovalKind::UserInputQuestion);
            assert_eq!(
                request.payload["fields"][0]["key"],
                json!("name"),
                "the child form payload must reach the client: {request:?}"
            );
        }
        other => panic!("expected ChildApprovalRequested, got {other:?}"),
    }

    adapter
        .respond_user_input(
            &handle,
            "form-child",
            UserInputAnswers {
                answers: vec!["a".into()],
                groups: vec![vec!["a".into(), "b".into()]],
            },
        )
        .await
        .expect("respond to the child question");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let form = requests
        .iter()
        .find(|entry| entry.path == "/api/session/session-child/form/form-child/reply")
        .unwrap_or_else(|| panic!("child form reply should be recorded: {requests:?}"));
    let body: Value = serde_json::from_str(&form.body).expect("form reply body should be JSON");
    assert_eq!(
        body,
        json!({ "answer": { "name": ["a", "b"] } }),
        "the reply must target the child session with every selected value"
    );
}

#[tokio::test]
async fn fork_returns_new_session_and_cancel_posts_interrupt_without_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"partial"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let forked = adapter
        .fork_session("session-1", std::path::Path::new("."))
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

#[test]
fn can_cancel_background_task_accepts_only_running_provider_jobs() {
    let adapter = OpenCodeAdapter::new();
    let task = |status: BackgroundTaskStatus, source: BackgroundTaskSource| BackgroundTaskSummary {
        status,
        source,
        ..BackgroundTaskSummary::default()
    };

    assert!(
        adapter.can_cancel_background_task(&task(
            BackgroundTaskStatus::Running,
            BackgroundTaskSource::ProviderJob
        )),
        "a running provider job must offer the stop affordance"
    );
    for status in [
        BackgroundTaskStatus::Completed,
        BackgroundTaskStatus::Failed,
        BackgroundTaskStatus::Cancelled,
    ] {
        assert!(
            !adapter.can_cancel_background_task(&task(status, BackgroundTaskSource::ProviderJob)),
            "a terminal provider job ({status:?}) must not offer the stop affordance"
        );
    }
    assert!(
        !adapter.can_cancel_background_task(&task(
            BackgroundTaskStatus::Running,
            BackgroundTaskSource::ProviderTool
        )),
        "a tool-derived task has no per-task stop endpoint"
    );
}

#[tokio::test]
async fn cancel_background_task_posts_the_job_cancel_endpoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", Vec::new(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start job cancel turn");
    let _session_id = wait_started(&mut rx).await;

    adapter
        .cancel_background_task(&handle, "job-7")
        .await
        .expect("cancel background job");

    let requests = server.state.requests.lock().await;
    let posted: Vec<&Recorded> = requests
        .iter()
        .filter(|entry| entry.path == "/api/experimental/job/job-7/cancel")
        .collect();
    assert_eq!(
        posted.len(),
        1,
        "cancel must post exactly once: {requests:?}"
    );
    assert_eq!(posted[0].method, "POST", "cancel must post: {requests:?}");
    drop(requests);
    adapter.cancel(&handle).await.expect("cancel turn");
}

#[tokio::test]
async fn cancel_background_task_surfaces_an_http_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", Vec::new(), "recovered final").await;
    server.fail_job_cancel(StatusCode::NOT_FOUND).await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start failed job cancel turn");
    let _session_id = wait_started(&mut rx).await;

    let error = adapter
        .cancel_background_task(&handle, "job-7")
        .await
        .expect_err("a refused cancel must surface an error");
    assert!(
        !matches!(error, braid_core::ports::AdapterError::Unsupported(_)),
        "a refused cancel must be a real failure: {error:?}"
    );

    let requests = server.state.requests.lock().await;
    assert!(
        requests
            .iter()
            .any(|entry| entry.path == "/api/experimental/job/job-7/cancel"),
        "the refused cancel must still have been posted: {requests:?}"
    );
    drop(requests);
    adapter.cancel(&handle).await.expect("cancel turn");
}

#[cfg(unix)]
#[tokio::test]
async fn managed_mode_parses_stdout_and_close_session_keeps_the_shared_child() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"hello"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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

    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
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
    assert!(
        !marker.exists(),
        "closing one session must keep the shared managed child alive: {} appeared",
        marker.display()
    );

    // The released session leaves no active turn, so the idle reaper owns the child from here.
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

/// Writes an executable fake `opencode serve` that traps TERM/INT into `marker`, announces the mock
/// server, and otherwise stays alive. Shared by the idle-reaper tests below.
#[cfg(unix)]
fn write_fake_managed_script(
    dir: &Path,
    name: &str,
    password: &str,
    url: &str,
    marker: &Path,
    spawn_log: Option<&Path>,
) -> PathBuf {
    let executable: PathBuf = dir.join(name);
    let count_line = match spawn_log {
        Some(log) => format!("printf 'spawn\\n' >> \"{}\"\n", log.display()),
        None => String::new(),
    };
    let script = format!(
        r#"#!/bin/sh
trap 'printf x > "{marker}"; exit 0' TERM INT
{count_line}printf 'server listening on {url}\n'
printf 'server password {password}\n'
while :; do sleep 1; done
"#,
        marker = marker.display(),
        count_line = count_line,
        url = url,
        password = password,
    );
    std::fs::write(&executable, script).expect("write fake managed executable");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
        .expect("make fake executable runnable");
    executable
}

/// Waits, bounded by `2s`, until `marker` exists.
#[cfg(unix)]
async fn wait_for_marker(marker: &Path) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("marker {} did not appear within 2s", marker.display()));
}

#[cfg(unix)]
#[tokio::test]
async fn managed_server_is_reaped_after_idle_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "reap-pass",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"done"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("reaped.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-reap.sh",
        "reap-pass",
        &server.url,
        &marker,
        None,
    );

    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start managed turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "managed turn did not complete: {events:?}"
    );

    assert!(
        !marker.exists(),
        "the shared child must still be alive right after the turn completes, before the idle budget elapses: {}",
        marker.display()
    );

    // Sleep past the 50ms idle budget so both the finished turn and the last-used stamp are idle.
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

#[cfg(unix)]
#[tokio::test]
async fn active_turn_is_not_reaped() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A single non-terminal delta with no `__close__` leaves the stream open, so the turn stays
    // active and its shared server must survive the reaper.
    let server = start_mock(
        "reap-pass",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"still running"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("reaped.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-active.sh",
        "reap-pass",
        &server.url,
        &marker,
        None,
    );

    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start active managed turn");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TextDelta { text, .. }) if text == "still running" => {
                    break;
                }
                Some(_) => {}
                None => panic!("stream closed before the live delta"),
            }
        }
    })
    .await
    .expect("active turn should publish its delta");

    // Enough idle time has elapsed that only the active turn can keep the server alive.
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    assert!(
        !marker.exists(),
        "a managed server with an active turn must never be reaped: {} appeared",
        marker.display()
    );

    adapter
        .cancel(&handle)
        .await
        .expect("cancel the active turn");
    let session = handle
        .provider_session_id
        .clone()
        .expect("active turn should carry a provider session");
    adapter
        .close_session(&session)
        .await
        .expect("close the managed session");
    assert!(
        !marker.exists(),
        "closing the session must keep the shared child alive: {} appeared",
        marker.display()
    );
    // Only the idle reaper stops a server that no session holds any more.
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

#[cfg(unix)]
#[tokio::test]
async fn turn_after_reap_respawns_managed_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "reap-pass",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"done"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("reaped.marker");
    let spawn_log = dir.path().join("spawns.log");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-respawn.sh",
        "reap-pass",
        &server.url,
        &marker,
        Some(&spawn_log),
    );

    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));

    // First turn completes, then the idle reaper stops its managed server.
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start first managed turn");
    let first = collect_to_completion(&mut rx).await;
    assert!(
        first
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "first managed turn did not complete: {first:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;

    // Second turn must start a fresh managed server from the same executable and still complete.
    let (tx2, mut rx2) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx2)
        .await
        .expect("start second managed turn");
    let second = collect_to_completion(&mut rx2).await;
    assert!(
        second
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "second managed turn did not complete after a reap: {second:?}"
    );

    let spawn_count = std::fs::read_to_string(&spawn_log)
        .map(|log| log.lines().filter(|line| *line == "spawn").count())
        .unwrap_or(0);
    assert!(
        spawn_count >= 2,
        "the managed executable should run again after a reap; spawn log {} contained {spawn_count} entries",
        spawn_log.display()
    );

    // Cleanup: dropping the adapter terminates the second managed child immediately.
    drop(adapter);
    wait_for_marker(&marker).await;
}

/// Writes a fake `opencode serve` that sleeps before announcing, so a managed spawn still waits for
/// its announcement while the reaper runs. Every TERM/INT appends one line to `kill_log`.
#[cfg(unix)]
fn write_slow_fake_managed_script(
    dir: &Path,
    name: &str,
    password: &str,
    url: &str,
    kill_log: &Path,
) -> PathBuf {
    let executable: PathBuf = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
trap 'printf "killed\n" >> "{kill_log}"; exit 0' TERM INT
sleep 0.3
printf 'server listening on {url}\n'
printf 'server password {password}\n'
while :; do sleep 1; done
"#,
        kill_log = kill_log.display(),
        url = url,
        password = password,
    );
    std::fs::write(&executable, script).expect("write slow fake managed executable");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
        .expect("make slow fake executable runnable");
    executable
}

/// Counts how many times the slow fake server was terminated.
#[cfg(unix)]
fn kill_count(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .map(|text| text.lines().filter(|line| *line == "killed").count())
        .unwrap_or(0)
}

// F1: a reaper that reaches the managed lock while a turn is still spawning must not terminate the
// newborn server once it finally acquires that lock.
#[cfg(unix)]
#[tokio::test]
async fn reaper_does_not_kill_a_server_while_a_turn_is_starting() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "reap-pass",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"done"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let kill_log = dir.path().join("kills.log");
    let executable = write_slow_fake_managed_script(
        dir.path(),
        "fake-opencode-slow.sh",
        "reap-pass",
        &server.url,
        &kill_log,
    );

    let adapter = Arc::new(
        OpenCodeAdapter::new()
            .with_executable(executable)
            .with_idle_reap_secs(Duration::from_millis(60)),
    );

    // First turn completes, then the idle reaper terminates its server: exactly one kill so far.
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start first managed turn");
    let first = collect_to_completion(&mut rx).await;
    assert!(
        first
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "first managed turn did not complete: {first:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while kill_count(&kill_log) < 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("first server should be reaped");

    // The second turn starts a slow-announcing server; the reaper runs while it is still spawning.
    let cwd = dir.path().to_path_buf();
    let adapter_for_turn = adapter.clone();
    let turn2 = tokio::spawn(async move {
        let (tx, mut rx) = mpsc::channel(64);
        adapter_for_turn
            .start_turn(ctx(&cwd, None), tx)
            .await
            .expect("start second managed turn");
        collect_to_completion(&mut rx).await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;

    let second = turn2.await.expect("second turn task should finish");
    assert!(
        second
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "second managed turn did not complete: {second:?}"
    );
    assert_eq!(
        kill_count(&kill_log),
        1,
        "the reaper killed the server of a turn that was still spawning"
    );

    drop(adapter);
}

// F3: a fork that arrives after the managed server was reaped must lazily respawn it instead of
// failing with "opencode server is not running".
#[cfg(unix)]
#[tokio::test]
async fn fork_after_reap_respawns_managed_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "reap-pass",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"done"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("reaped.marker");
    let spawn_log = dir.path().join("spawns.log");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-fork.sh",
        "reap-pass",
        &server.url,
        &marker,
        Some(&spawn_log),
    );

    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let mut ready = adapter.watch_managed_ready();
    assert_eq!(*ready.borrow(), 0);

    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start first managed turn");
    assert!(
        ready.has_changed().expect("watch open"),
        "start_turn spawning the managed server must notify readiness"
    );
    assert_eq!(*ready.borrow_and_update(), 1);
    let first = collect_to_completion(&mut rx).await;
    assert!(
        first
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "first managed turn did not complete: {first:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;

    let forked = adapter
        .fork_session("session-1", std::path::Path::new("."))
        .await
        .expect("fork after reap should respawn the managed server");
    assert_eq!(forked, "session-fork");
    assert!(
        ready.has_changed().expect("watch open"),
        "fork_session respawning the managed server must notify readiness"
    );
    assert_eq!(*ready.borrow_and_update(), 2);

    let spawn_count = std::fs::read_to_string(&spawn_log)
        .map(|log| log.lines().filter(|line| *line == "spawn").count())
        .unwrap_or(0);
    assert!(
        spawn_count >= 2,
        "fork after a reap should respawn the managed executable; spawn log {} contained {spawn_count} entries",
        spawn_log.display()
    );

    // Cleanup: dropping the adapter terminates the respawned managed child.
    drop(adapter);
}

#[tokio::test]
async fn sse_disconnect_reconciles_only_unstreamed_suffix_then_completes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"hello"}}).to_string(),
            "__close__".to_owned(),
        ],
        "hello recovered",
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
            NormalizedAgentEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        vec!["hello", " recovered"],
        "reconciliation must publish exactly the not-yet-streamed suffix: {events:?}"
    );
    assert_eq!(
        texts.concat(),
        "hello recovered",
        "joined deltas must equal the persisted answer once: {events:?}"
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
            json!({"type":"session.usage.updated","data":{"sessionID":"session-1","cost":0.25,"tokens":{"input":11,"output":22,"reasoning":3,"cache":{"read":0,"write":0}}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
                if usage.input_tokens == 11
                    && usage.output_tokens == 25
                    && usage.total_tokens == 36
                    && usage.cost_usd == Some(0.25)
        )),
        "TurnCompleted should carry the latest usage.updated tokens and cost: {events:?}"
    );
}

#[tokio::test]
async fn step_ended_usage_is_summed_without_waiting_for_usage_updated() {
    let dir = tempfile::tempdir().expect("tempdir");
    // The completion frame carries no usage and the ephemeral session.usage.updated broadcast is
    // absent (or may arrive after completion); durable step.ended frames must supply the turn total.
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.step.started","created":900,"data":{"sessionID":"session-2","assistantMessageID":"other"}}).to_string(),
            json!({"type":"session.step.streamed","created":950,"data":{"sessionID":"session-2","assistantMessageID":"other"}}).to_string(),
            json!({"type":"session.step.ended","created":990,"data":{"sessionID":"session-2","assistantMessageID":"other","cost":99.0,"tokens":{"input":999,"output":999,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
            json!({"type":"session.step.started","created":1000,"data":{"sessionID":"session-1","assistantMessageID":"msg-1"}}).to_string(),
            json!({"type":"session.step.streamed","created":2500,"data":{"sessionID":"session-1","assistantMessageID":"msg-1"}}).to_string(),
            json!({"type":"session.step.ended","created":2600,"data":{"sessionID":"session-1","assistantMessageID":"msg-1","cost":0.25,"tokens":{"input":10,"output":20,"reasoning":3,"cache":{"read":0,"write":0}}}}).to_string(),
            json!({"type":"session.step.started","created":3000,"data":{"sessionID":"session-1","assistantMessageID":"msg-2"}}).to_string(),
            json!({"type":"session.step.streamed","created":4100,"data":{"sessionID":"session-1","assistantMessageID":"msg-2"}}).to_string(),
            json!({"type":"session.step.ended","created":4200,"data":{"sessionID":"session-1","assistantMessageID":"msg-2","cost":0.5,"tokens":{"input":5,"output":30,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start step usage turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { usage: Some(usage) }
                if usage.input_tokens == 15
                    && usage.output_tokens == 53
                    && usage.total_tokens == 68
                    && usage.cost_usd == Some(0.75)
                    && usage.generation_ms == Some(2600)
        )),
        "TurnCompleted should sum durable step.ended usage and generation time for its own session: {events:?}"
    );
}

#[tokio::test]
async fn step_ended_reports_current_context_occupancy_with_catalog_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            // The session-wide cumulative counter is spend, never current occupancy.
            json!({"type":"session.usage.updated","data":{"sessionID":"session-1","cost":0.25,"tokens":{"input":90000,"output":10000,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
            json!({"type":"session.step.ended","created":2600,"data":{"sessionID":"session-1","assistantMessageID":"msg-1","cost":0.25,"tokens":{"input":100,"output":20,"reasoning":5,"cache":{"read":300,"write":10}}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    server
        .set_catalog(json!({
            "data": [{
                "id": "deepseek-v4.1-flash",
                "modelID": "deepseek-v4.1-flash",
                "providerID": "gateway",
                "name": "DeepSeek V4.1 Flash (latest)",
                "enabled": true,
                "limit": { "context": 200000, "output": 8192 },
                "variants": [{ "id": "high" }],
            }]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let mut turn = ctx(dir.path(), None);
    turn.model = "gateway/deepseek-v4.1-flash".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start context usage turn");
    let events = collect_to_completion(&mut rx).await;
    let usage_updates: Vec<(u64, u64)> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens,
                window_tokens,
            } => Some((*used_tokens, *window_tokens)),
            _ => None,
        })
        .collect();
    assert_eq!(
        usage_updates,
        vec![(435, 200_000)],
        "the step occupancy is input + output + reasoning + both cache buckets: {events:?}"
    );

    // A later step in the same session reuses the cached window and reports its own new occupancy.
    *server.state.script.lock().await = vec![
        json!({"type":"session.step.ended","created":3000,"data":{"sessionID":"session-1","assistantMessageID":"msg-2","cost":0.1,"tokens":{"input":50,"output":10,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
        json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
    ];
    let mut next = ctx(dir.path(), Some("session-1"));
    next.turn_id = "turn-2".to_owned();
    next.model = "gateway/deepseek-v4.1-flash".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(next, tx)
        .await
        .expect("start second context usage turn");
    let events = collect_to_completion(&mut rx).await;
    let usage_updates: Vec<(u64, u64)> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens,
                window_tokens,
            } => Some((*used_tokens, *window_tokens)),
            _ => None,
        })
        .collect();
    assert_eq!(
        usage_updates,
        vec![(60, 200_000)],
        "each finished step reports its own occupancy with the cached window: {events:?}"
    );
}

#[tokio::test]
async fn step_ended_context_usage_is_skipped_without_catalog_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.step.ended","created":2600,"data":{"sessionID":"session-1","assistantMessageID":"msg-1","cost":0.25,"tokens":{"input":100,"output":20,"reasoning":5,"cache":{"read":300,"write":10}}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    server
        .set_catalog(json!({
            "data": [{
                "id": "deepseek-v4.1-flash",
                "modelID": "deepseek-v4.1-flash",
                "providerID": "gateway",
                "name": "DeepSeek V4.1 Flash (latest)",
                "enabled": true,
                "limit": { "context": 0 },
                "variants": [],
            }]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let mut turn = ctx(dir.path(), None);
    turn.model = "gateway/deepseek-v4.1-flash".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start windowless context usage turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, NormalizedAgentEvent::ContextUsageUpdated { .. })),
        "a missing or zero catalog window must emit no context usage: {events:?}"
    );
}

#[tokio::test]
async fn cumulative_session_usage_is_reported_as_a_per_turn_delta() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.usage.updated","data":{"sessionID":"session-1","cost":0.25,"tokens":{"input":11,"output":22,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start first turn");
    let first = collect_to_completion(&mut rx).await;
    assert!(
        first.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { usage: Some(usage) }
                if usage.input_tokens == 11
                    && usage.output_tokens == 22
                    && usage.total_tokens == 33
                    && usage.cost_usd == Some(0.25)
                    && usage.generation_ms.is_none()
        )),
        "first turn should report its own usage: {first:?}"
    );

    *server.state.script.lock().await = vec![
        json!({"type":"session.usage.updated","data":{"sessionID":"session-1","cost":0.35,"tokens":{"input":13,"output":30,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
        json!({"type":"session.usage.updated","data":{"sessionID":"session-1","cost":0.5,"tokens":{"input":15,"output":40,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
        json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
    ];
    let mut second_ctx = ctx(dir.path(), Some("session-1"));
    second_ctx.turn_id = "turn-2".to_owned();
    let (tx2, mut rx2) = mpsc::channel(64);
    adapter
        .start_turn(second_ctx, tx2)
        .await
        .expect("start second turn");
    let second = collect_to_completion(&mut rx2).await;
    assert!(
        second.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { usage: Some(usage) }
                if usage.input_tokens == 4
                    && usage.output_tokens == 18
                    && usage.total_tokens == 22
                    && usage.cost_usd == Some(0.25)
                    && usage.generation_ms.is_none()
        )),
        "second turn should subtract the session baseline: {second:?}"
    );

    *server.state.script.lock().await = vec![
        json!({"type":"session.usage.updated","data":{"sessionID":"session-1","cost":0.1,"tokens":{"input":3,"output":6,"reasoning":0,"cache":{"read":0,"write":0}}}}).to_string(),
        json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
    ];
    let mut third_ctx = ctx(dir.path(), Some("session-1"));
    third_ctx.turn_id = "turn-3".to_owned();
    let (tx3, mut rx3) = mpsc::channel(64);
    adapter
        .start_turn(third_ctx, tx3)
        .await
        .expect("start third turn");
    let third = collect_to_completion(&mut rx3).await;
    assert!(
        third.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { usage: Some(usage) }
                if usage.input_tokens == 3
                    && usage.output_tokens == 6
                    && usage.total_tokens == 9
                    && usage.cost_usd == Some(0.1)
        )),
        "a restarted server counter should not subtract above itself: {third:?}"
    );
}

#[tokio::test]
async fn failed_terminal_fails_turn_with_provider_code_and_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.execution.failed","data":{"sessionID":"session-1","error":{"type":"provider_error","message":"boom"}}}).to_string(),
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
        .expect("start failed-terminal turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnFailed { error_code, message }
                if error_code == "provider_error" && message == "boom"
        )),
        "execution.failed must fail the turn with the provider error type and message: {events:?}"
    );
}

#[tokio::test]
async fn interrupted_terminal_fails_turn_with_interruption_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.execution.interrupted","data":{"sessionID":"session-1","reason":"user"}}).to_string(),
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
        .expect("start interrupted-terminal turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnFailed { error_code, message }
                if error_code == "execution_interrupted" && message.contains("user")
        )),
        "execution.interrupted must fail the turn with the interruption code and reason: {events:?}"
    );
}

#[tokio::test]
async fn shutdown_interruption_reports_its_own_error_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.execution.interrupted","data":{"sessionID":"session-1","reason":"shutdown"}}).to_string(),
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
        .expect("start shutdown-interrupted turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnFailed { error_code, message }
                if error_code == "execution_shutdown" && message.contains("shutdown")
        )),
        "a shutdown interruption must fail the turn with its own code and reason: {events:?}"
    );
}

#[tokio::test]
async fn foreign_execution_succeeded_does_not_end_the_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.execution.succeeded","data":{"sessionID":"other-session"}}).to_string(),
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"hello"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
        .expect("start foreign-terminal turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "hello"
        )),
        "own-session delta after the foreign terminal frame was lost: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "only the own-session terminal frame may complete the turn: {events:?}"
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
    // A timed-out execution must not stay running behind the shared server: the session would keep
    // ignoring later prompts. The interrupt is posted right after the failure event.
    wait_for_request(&server, "POST", "/api/session/session-1/interrupt").await;
    assert!(
        !server.task.is_finished(),
        "watchdog must not terminate the attached mock server"
    );

    // The same server still serves a later turn once it produces a completion frame.
    *server.state.script.lock().await = vec![
        json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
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
async fn foreign_session_traffic_does_not_extend_the_turn_silence_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Empty script: this turn stays silent after `server.connected`, while another client of the
    // same server keeps the shared event stream busy for longer than the whole budget.
    let server = start_mock("secret", vec![], "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_watchdog_timeouts(
            Duration::from_millis(300),
            Duration::from_secs(2),
            Duration::from_secs(2),
        );
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start quiet turn");

    let events = server.state.events.clone();
    let noise = tokio::spawn(async move {
        for _ in 0..70 {
            let _ = events.send(
                json!({
                    "type": "session.text.delta",
                    "data": {
                        "sessionID": "other-session",
                        "assistantMessageID": "msg-other",
                        "ordinal": 0,
                        "delta": "noise",
                    },
                })
                .to_string(),
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });

    let error_code = tokio::time::timeout(Duration::from_millis(2500), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnFailed { error_code, .. }) => break error_code,
                Some(_) => {}
                None => panic!("quiet turn event stream closed before a failure event"),
            }
        }
    })
    .await
    .expect("foreign frames on the shared stream must not reset this turn's silence budget");
    noise.abort();
    assert_eq!(error_code, "streaming_timeout", "unexpected failure code");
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

/// Builds a `/api/provider` snapshot. Each row names one provider, its activation and its model
/// ids; a provider listed with no models stays enabled but contributes no selectable row.
fn provider_snapshot(providers: &[(&str, &[&str])]) -> Value {
    json!({
        "data": providers
            .iter()
            .map(|(id, models)| {
                let model_map: serde_json::Map<String, Value> = models
                    .iter()
                    .map(|model| ((*model).to_owned(), json!({ "id": model })))
                    .collect();
                json!({
                    "id": id,
                    "name": id,
                    "activation": "enabled",
                    "enabled": true,
                    "models": model_map,
                })
            })
            .collect::<Vec<_>>()
    })
}

fn catalog_model(
    provider_id: &str,
    model_id: &str,
    name: &str,
    enabled: bool,
    variants: &[&str],
) -> Value {
    json!({
        "id": model_id,
        "modelID": model_id,
        "providerID": provider_id,
        "name": name,
        "enabled": enabled,
        "variants": variants.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
    })
}

#[tokio::test]
async fn catalog_lists_enabled_models_with_provider_qualified_ids() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high", "low", "max"]),
                catalog_model("gateway", "disabled-model", "Disabled Model", false, &["high"]),
                catalog_model("opencode", "seaglass-alpha-free", "Seaglass Alpha Free", true, &["minimal", "max"]),
            ]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = adapter.list_models().await.expect("list models");
    let mut ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "gateway/deepseek-v4.1-flash",
            "opencode/seaglass-alpha-free"
        ],
        "only the enabled models should be listed under <providerID>/<modelID>: {models:?}"
    );

    let deepseek = models
        .iter()
        .find(|model| model.model_id == "gateway/deepseek-v4.1-flash")
        .expect("enabled gateway model should be present");
    assert_eq!(
        deepseek.display_name, "DeepSeek V4.1 Flash (latest)",
        "catalog display name should be preserved: {deepseek:?}"
    );
    assert_eq!(
        deepseek.reasoning_efforts,
        vec!["high", "low", "max"],
        "variant ids should be preserved as reasoning efforts in order: {deepseek:?}"
    );
}

#[tokio::test]
async fn catalog_retries_while_the_server_is_still_settling() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .queue_catalog_responses(vec![json!({"data":[]}), json!({"data":[]})])
        .await;
    server
        .set_catalog(json!({
            "data": [catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high"])]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("catalog discovery should settle within the test timeout")
        .expect("list models");
    let ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["gateway/deepseek-v4.1-flash"],
        "the settled catalog must replace the neutral fallback: {models:?}"
    );
    let catalog_requests = server
        .state
        .requests
        .lock()
        .await
        .iter()
        .filter(|request| request.method == "GET" && request.path == "/api/model")
        .count();
    assert!(
        catalog_requests > 1,
        "a settling catalog must be read more than once; got {catalog_requests} requests"
    );
}

#[tokio::test]
async fn catalog_http_failure_falls_back_to_neutral_default() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server.fail_catalog();
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = adapter
        .list_models()
        .await
        .expect("a failed catalog read should fall back, not fail discovery");
    assert_eq!(
        models.len(),
        1,
        "catalog failure should yield exactly the fallback descriptor: {models:?}"
    );
    assert_eq!(
        models[0].model_id, "opencode/default",
        "catalog failure should yield the neutral fallback model: {models:?}"
    );
    let requests = server.state.requests.lock().await;
    assert!(
        requests
            .iter()
            .any(|request| request.method == "GET" && request.path == "/api/model"),
        "the adapter should attempt the catalog request before falling back: {requests:?}"
    );
}

#[tokio::test]
async fn catalog_without_enabled_models_falls_back_to_neutral_default() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .set_catalog(json!({
            "data": [catalog_model("gateway", "disabled-model", "Disabled Model", false, &["high"])]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = adapter
        .list_models()
        .await
        .expect("an empty enabled catalog should fall back, not fail discovery");
    assert_eq!(
        models.len(),
        1,
        "a catalog with no enabled model should yield exactly the fallback: {models:?}"
    );
    assert_eq!(
        models[0].model_id, "opencode/default",
        "a catalog with no enabled model should yield the neutral fallback: {models:?}"
    );

    // AC-001: a raw catalog that stays empty through the catalog window must also fall back
    // instead of exposing an empty selectable list.
    server.set_catalog(json!({ "data": [] })).await;
    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("an unsettled empty catalog should fall back within the catalog window")
        .expect("empty catalog discovery must not fail");
    assert_eq!(
        models.len(),
        1,
        "an unsettled empty catalog should yield exactly the fallback: {models:?}"
    );
    assert_eq!(
        models[0].model_id, "opencode/default",
        "an unsettled empty catalog should yield the neutral fallback: {models:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn discovery_does_not_start_a_managed_server_before_the_first_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("managed-pass", succeeded_script(), "recovered final").await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high", "low", "max"])
            ]
        }))
        .await;
    let spawn_log = dir.path().join("spawns.log");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-catalog.sh",
        "managed-pass",
        &server.url,
        &dir.path().join("marker"),
        Some(&spawn_log),
    );

    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));

    // Discovery with no running server must answer the fallback catalog instead of paying for a
    // full server start (and its MCP fan-out) before any turn exists.
    let before = adapter.list_models().await.expect("fallback discovery");
    assert_eq!(
        before.len(),
        1,
        "a lazy discovery returns exactly the fallback descriptor: {before:?}"
    );
    assert_eq!(
        before[0].model_id, "opencode/default",
        "a lazy discovery returns the neutral fallback: {before:?}"
    );
    assert!(
        !spawn_log.exists(),
        "discovery must not spawn a managed child before the first turn: {} exists",
        spawn_log.display()
    );

    // The first turn starts the shared server, and a later discovery reads its real catalog.
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start managed turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "the first managed turn did not complete: {events:?}"
    );

    let after = adapter.list_models().await.expect("catalog discovery");
    assert_eq!(
        after
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["gateway/deepseek-v4.1-flash"],
        "a running managed server serves its catalog: {after:?}"
    );
    assert_eq!(
        after[0].reasoning_efforts,
        vec!["high", "low", "max"],
        "managed discovery should preserve variant ids in order: {after:?}"
    );

    let spawn_count = std::fs::read_to_string(&spawn_log)
        .map(|log| log.lines().filter(|line| *line == "spawn").count())
        .unwrap_or(0);
    assert_eq!(
        spawn_count,
        1,
        "exactly one managed child may be started: {} held {spawn_count} entries",
        spawn_log.display()
    );

    drop(adapter);
}

#[cfg(unix)]
#[tokio::test]
async fn on_demand_discovery_spawns_the_managed_server_and_settles_its_catalog() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("managed-pass", succeeded_script(), "recovered final").await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high", "low", "max"])
            ]
        }))
        .await;
    let spawn_log = dir.path().join("on-demand-spawns.log");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-on-demand.sh",
        "managed-pass",
        &server.url,
        &dir.path().join("marker"),
        Some(&spawn_log),
    );

    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let ready = adapter.watch_managed_ready();
    assert!(!ready.has_changed().expect("watch open"));

    // Passive discovery remains lazy even when an executable exists.
    let passive = adapter.list_models().await.expect("passive discovery");
    assert_eq!(passive.len(), 1);
    assert_eq!(passive[0].model_id, "opencode/default");
    assert!(
        !spawn_log.exists(),
        "passive discovery must never start the managed server"
    );
    assert!(!ready.has_changed().expect("watch open"));

    // An explicit on-demand refresh starts the managed server and settles its real catalog.
    let models = tokio::time::timeout(Duration::from_secs(10), adapter.list_models_on_demand())
        .await
        .expect("on-demand discovery should settle within the test timeout")
        .expect("on-demand discovery");
    assert_eq!(
        models
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["gateway/deepseek-v4.1-flash"],
        "on-demand discovery must return the settled catalog: {models:?}"
    );
    assert!(
        ready.has_changed().expect("watch open"),
        "spawning the managed server must notify readiness subscribers"
    );
    assert_eq!(*ready.borrow(), 1);

    // A second on-demand refresh reuses the running server instead of spawning another child.
    let again = adapter
        .list_models_on_demand()
        .await
        .expect("second on-demand discovery");
    assert_eq!(again[0].model_id, "gateway/deepseek-v4.1-flash");
    let spawn_count = std::fs::read_to_string(&spawn_log)
        .map(|log| log.lines().filter(|line| *line == "spawn").count())
        .unwrap_or(0);
    assert_eq!(
        spawn_count,
        1,
        "on-demand discovery must reuse the running managed server: {} held {spawn_count} entries",
        spawn_log.display()
    );
    drop(adapter);
}

fn recorded_json(request: &Recorded) -> Value {
    serde_json::from_str(&request.body).unwrap_or_else(|error| {
        panic!(
            "{} {} body is not JSON: {error}: {}",
            request.method, request.path, request.body
        )
    })
}

fn percent_decode_path(uri_path: &str) -> String {
    let bytes = uri_path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Some(high) = (bytes[index + 1] as char).to_digit(16)
            && let Some(low) = (bytes[index + 2] as char).to_digit(16)
        {
            decoded.push((high * 16 + low) as u8);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(decoded).expect("decoded file URI path should be UTF-8")
}

fn succeeded_script() -> Vec<String> {
    vec![json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string()]
}

#[tokio::test]
async fn v2_supervised_new_session_carries_location_model_and_ask_permissions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let mut turn = ctx(dir.path(), None);
    turn.model = "gateway/deepseek-v4.1-flash".to_owned();
    turn.reasoning_effort = Some("high".to_owned());
    turn.permission_mode = PermissionMode::Supervised;
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start supervised turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let create = requests
        .iter()
        .find(|request| request.method == "POST" && request.path == "/api/session")
        .expect("new turn should record a session-create request");
    let body = recorded_json(create);
    assert_eq!(
        body["location"],
        json!({"directory": dir.path().to_string_lossy().into_owned()}),
        "create location must be the turn working directory: {body}"
    );
    assert_eq!(
        body["model"],
        json!({"id":"deepseek-v4.1-flash","providerID":"gateway","variant":"high"}),
        "create model must carry the qualified id and reasoning variant: {body}"
    );
    assert_eq!(
        body["permissions"],
        json!([{"action":"*","resource":"*","effect":"ask"},{"action":"browser","resource":"*","effect":"deny"},{"action":"skill","resource":"browser","effect":"deny"}]),
        "supervised create must ask for all permissions: {body}"
    );
}

#[tokio::test]
async fn v2_full_access_new_session_allows_all_permissions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let mut turn = ctx(dir.path(), None);
    turn.model = "gateway/deepseek-v4.1-flash".to_owned();
    turn.reasoning_effort = Some("high".to_owned());
    turn.permission_mode = PermissionMode::FullAccess;
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start full-access turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let create = requests
        .iter()
        .find(|request| request.method == "POST" && request.path == "/api/session")
        .expect("new turn should record a session-create request");
    let body = recorded_json(create);
    assert_eq!(
        body["permissions"],
        json!([{"action":"*","resource":"*","effect":"allow"},{"action":"browser","resource":"*","effect":"deny"},{"action":"skill","resource":"browser","effect":"deny"}]),
        "full-access create must allow all permissions: {body}"
    );
}

#[tokio::test]
async fn v2_resumed_session_updates_permissions_and_model_before_prompt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let mut turn = ctx(dir.path(), Some("session-1"));
    turn.model = "gateway/deepseek-v4.1-flash".to_owned();
    turn.reasoning_effort = Some("high".to_owned());
    turn.permission_mode = PermissionMode::FullAccess;
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start resumed turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    assert!(
        !requests
            .iter()
            .any(|request| request.method == "POST" && request.path == "/api/session"),
        "resumed turn must not create another session: {requests:?}"
    );
    let patch_index = requests
        .iter()
        .position(|request| request.method == "PATCH" && request.path == "/api/session/session-1")
        .expect("resumed turn should patch session permissions");
    let model_index = requests
        .iter()
        .position(|request| {
            request.method == "POST" && request.path == "/api/session/session-1/model"
        })
        .expect("resumed turn should post the selected model");
    let prompt_index = requests
        .iter()
        .position(|request| request.path == "/api/session/session-1/prompt")
        .expect("resumed turn should post a prompt");
    assert_eq!(
        recorded_json(&requests[patch_index])["permissions"],
        json!([{"action":"*","resource":"*","effect":"allow"},{"action":"browser","resource":"*","effect":"deny"},{"action":"skill","resource":"browser","effect":"deny"}]),
        "resume must apply the current permission mode: {:?}",
        requests[patch_index]
    );
    assert_eq!(
        recorded_json(&requests[model_index])["model"],
        json!({"id":"deepseek-v4.1-flash","providerID":"gateway","variant":"high"}),
        "resume must apply the selected model: {:?}",
        requests[model_index]
    );
    assert!(
        patch_index < prompt_index && model_index < prompt_index,
        "permission patch and model update must precede the prompt: {requests:?}"
    );
}

#[tokio::test]
async fn v2_unchanged_session_skips_redundant_setup_and_changes_only_the_delta() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    async fn run_turn(adapter: &OpenCodeAdapter, turn: TurnContext) {
        let (tx, mut rx) = mpsc::channel(64);
        adapter
            .start_turn(turn, tx)
            .await
            .expect("start resumed turn");
        let _ = collect_to_completion(&mut rx).await;
    }

    let mut first = ctx(dir.path(), Some("session-1"));
    first.model = "gateway/deepseek-v4.1-flash".to_owned();
    first.reasoning_effort = Some("high".to_owned());
    first.permission_mode = PermissionMode::FullAccess;
    run_turn(&adapter, first.clone()).await;

    // An identical follow-up must not repeat either setup request.
    run_turn(&adapter, first.clone()).await;
    {
        let requests = server.state.requests.lock().await;
        let count = |method: &str, path: &str| {
            requests
                .iter()
                .filter(|request| request.method == method && request.path == path)
                .count()
        };
        assert_eq!(count("PATCH", "/api/session/session-1"), 1);
        assert_eq!(count("POST", "/api/session/session-1/model"), 1);
        assert_eq!(count("POST", "/api/session/session-1/prompt"), 2);
    }

    // Changing only the permission mode updates only permissions.
    let mut permission_changed = first.clone();
    permission_changed.permission_mode = PermissionMode::Supervised;
    run_turn(&adapter, permission_changed.clone()).await;
    {
        let requests = server.state.requests.lock().await;
        let count = |method: &str, path: &str| {
            requests
                .iter()
                .filter(|request| request.method == method && request.path == path)
                .count()
        };
        assert_eq!(count("PATCH", "/api/session/session-1"), 2);
        assert_eq!(count("POST", "/api/session/session-1/model"), 1);
        assert_eq!(count("POST", "/api/session/session-1/prompt"), 3);
        let last_permission = requests
            .iter()
            .rfind(|request| request.method == "PATCH")
            .expect("permission patch");
        assert_eq!(
            recorded_json(last_permission)["permissions"],
            json!([{"action":"*","resource":"*","effect":"ask"},{"action":"browser","resource":"*","effect":"deny"},{"action":"skill","resource":"browser","effect":"deny"}]),
            "permission change must send the new mode"
        );
    }

    // Changing only the model updates only the model.
    let mut model_changed = permission_changed;
    model_changed.model = "gateway/glm-5.3".to_owned();
    model_changed.reasoning_effort = Some("low".to_owned());
    run_turn(&adapter, model_changed).await;
    {
        let requests = server.state.requests.lock().await;
        let count = |method: &str, path: &str| {
            requests
                .iter()
                .filter(|request| request.method == method && request.path == path)
                .count()
        };
        assert_eq!(count("PATCH", "/api/session/session-1"), 2);
        assert_eq!(count("POST", "/api/session/session-1/model"), 2);
        assert_eq!(count("POST", "/api/session/session-1/prompt"), 4);
    }
}

#[tokio::test]
async fn v2_prompt_carries_text_and_percent_encoded_files_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    // A resumed session isolates the prompt body from session creation in this slice.
    let mut turn = ctx(dir.path(), Some("session-1"));
    turn.resolved_attachments = vec![ResolvedAttachment {
        attachment_id: "attachment-1".to_owned(),
        filename: "a b.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        size_bytes: 3,
        sha256: "00".repeat(32),
        path: PathBuf::from("/tmp/dir with space/a b.txt"),
    }];
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start attachment turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let prompt = requests
        .iter()
        .find(|request| request.path == "/api/session/session-1/prompt")
        .expect("prompt request should be recorded");
    let body = recorded_json(prompt);
    assert_eq!(body["text"], json!("hello"), "prompt must carry user text");
    assert_eq!(
        body["files"],
        json!([{"uri":"file:///tmp/dir%20with%20space/a%20b.txt","name":"a b.txt"}]),
        "attachments must be percent-encoded file URIs with their original names: {body}"
    );
    let uri = body["files"][0]["uri"]
        .as_str()
        .expect("files[0].uri should be a string");
    assert!(uri.contains("%20"), "URI must percent-encode spaces: {uri}");
    let decoded = percent_decode_path(uri.strip_prefix("file://").expect("file URI prefix"));
    assert_eq!(
        decoded, "/tmp/dir with space/a b.txt",
        "decoded URI path must be the original attachment path: {uri}"
    );
    for removed in ["model", "parts", "reasoning_effort", "attachments"] {
        assert!(
            body.get(removed).is_none(),
            "v2 prompt must not carry `{removed}`: {body}"
        );
    }
}

/// Writes one skill or command manifest under `root`.
fn write_extension(root: &Path, relative: &str, body: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().expect("manifest parent")).expect("create manifest dir");
    std::fs::write(path, body).expect("write manifest");
}

#[tokio::test]
async fn v2_prompt_sends_a_picked_skill_as_a_structured_attachment() {
    let dir = tempfile::tempdir().expect("project");
    let home = tempfile::tempdir().expect("home");
    write_extension(
        dir.path(),
        ".opencode/skills/bro/SKILL.md",
        "---\nname: bro\ndescription: Restate the last message.\n---\n\nBody.\n",
    );
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_extension_home(home.path());
    let mut turn = ctx(dir.path(), Some("session-1"));
    turn.user_message.text = "@bro".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start skill turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let prompt = requests
        .iter()
        .find(|request| request.path == "/api/session/session-1/prompt")
        .expect("skill-only prompt must still reach the prompt endpoint");
    let body = recorded_json(prompt);
    assert_eq!(
        body["text"],
        json!("@bro"),
        "prompt keeps the visible token"
    );
    assert_eq!(
        body["skills"],
        json!([{
            "id": "bro",
            "mention": { "start": 0, "end": 4, "text": "@bro" },
        }]),
        "a picked skill must arrive as a structured attachment: {body}"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/api/session/session-1/command"),
        "a skill must not run through the command endpoint: {requests:?}"
    );
}

#[tokio::test]
async fn v2_command_runs_through_the_command_endpoint() {
    let dir = tempfile::tempdir().expect("project");
    let home = tempfile::tempdir().expect("home");
    write_extension(
        dir.path(),
        ".opencode/commands/team/review.md",
        "---\ndescription: Team review.\n---\n\nReview $ARGUMENTS.\n",
    );
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_extension_home(home.path());
    let mut turn = ctx(dir.path(), Some("session-1"));
    turn.user_message.text = "/team/review --staged".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start command turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let command = requests
        .iter()
        .find(|request| request.path == "/api/session/session-1/command")
        .expect("a picked command must reach the command endpoint");
    assert_eq!(
        recorded_json(command),
        json!({ "name": "team/review", "text": "--staged" }),
        "the command request carries its name and arguments"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/api/session/session-1/prompt"),
        "a command must not also post a prompt: {requests:?}"
    );
}

#[tokio::test]
async fn v2_unknown_extension_tokens_stay_ordinary_prompt_text() {
    let dir = tempfile::tempdir().expect("project");
    let home = tempfile::tempdir().expect("home");
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_extension_home(home.path());
    let mut turn = ctx(dir.path(), Some("session-1"));
    turn.user_message.text = "@missing and /missing".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start plain turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let prompt = requests
        .iter()
        .find(|request| request.path == "/api/session/session-1/prompt")
        .expect("unknown tokens stay on the prompt endpoint");
    let body = recorded_json(prompt);
    assert_eq!(body["text"], json!("@missing and /missing"));
    assert!(
        body.get("skills").is_none(),
        "an unknown mention must not become an attachment: {body}"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request.path == "/api/session/session-1/command"),
        "an unknown slash token must not run a command: {requests:?}"
    );
}

#[tokio::test]
async fn v2_legacy_default_model_omits_create_model() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", succeeded_script(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let mut turn = ctx(dir.path(), None);
    turn.model = "opencode/default".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(turn, tx)
        .await
        .expect("start legacy-model turn");
    let _ = collect_to_completion(&mut rx).await;

    let requests = server.state.requests.lock().await;
    let create = requests
        .iter()
        .find(|request| request.method == "POST" && request.path == "/api/session")
        .expect("new turn should record a session-create request");
    let body = recorded_json(create);
    assert!(
        body.get("model").is_none(),
        "legacy default model must omit the create model reference: {body}"
    );
    assert_eq!(
        body["location"],
        json!({"directory": dir.path().to_string_lossy().into_owned()}),
        "legacy create still carries the workspace location: {body}"
    );
    assert_eq!(
        body["permissions"],
        json!([{"action":"*","resource":"*","effect":"ask"},{"action":"browser","resource":"*","effect":"deny"},{"action":"skill","resource":"browser","effect":"deny"}]),
        "legacy create still carries supervised permissions: {body}"
    );
}

/// AC-001: the first non-empty startup response is transient and must not become the catalog.
#[tokio::test]
async fn ac001_transient_startup_catalog_is_never_returned() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .set_provider_snapshot(provider_snapshot(&[("gateway", &["deepseek-v4.1-flash"])]))
        .await;
    server
        .queue_catalog_responses(vec![json!({
            "data": [catalog_model("auto-only", "auto-detected", "Auto Detected", true, &["high"])]
        })])
        .await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high"])
            ]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("catalog discovery should settle within the test timeout")
        .expect("list models");
    let ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["gateway/deepseek-v4.1-flash"],
        "the settled gateway catalog must replace the transient auto-detected catalog: {models:?}"
    );
    assert!(
        !ids.iter().any(|id| id.starts_with("auto-only/")),
        "a transient auto-detected row must never be selectable: {models:?}"
    );
}

/// AC-002: filtering follows the enabled-provider snapshot, including zero-model providers.
#[tokio::test]
async fn ac002_configured_provider_filter_excludes_auto_only_and_empty_opencode() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .set_provider_snapshot(provider_snapshot(&[
            ("gateway", &["deepseek-v4.1-flash", "gateway-extra"]),
            ("opencode", &[]),
        ]))
        .await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high"]),
                catalog_model("gateway", "gateway-extra", "Gateway Extra", true, &["medium"]),
                catalog_model("gateway", "disabled-model", "Disabled Model", false, &["high"]),
                catalog_model("auto-only", "auto-detected", "Auto Detected", true, &["high"]),
                catalog_model("opencode", "seaglass-alpha-free", "Seaglass Alpha Free", true, &["max"])
            ]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = adapter.list_models().await.expect("list models");
    let mut ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec!["gateway/deepseek-v4.1-flash", "gateway/gateway-extra"],
        "only models of enabled providers with listed models may be selectable: {models:?}"
    );
    let provider_reads = server
        .state
        .requests
        .lock()
        .await
        .iter()
        .filter(|request| request.path == "/api/provider")
        .count();
    assert!(
        provider_reads > 0,
        "configured-provider filtering must read /api/provider: got {provider_reads} reads"
    );
}

/// AC-001: an absent provider source degrades to the stable-catalog rule.
#[tokio::test]
async fn ac001_absent_provider_route_still_returns_the_stable_catalog() {
    let server = start_mock("secret", vec![], "recovered final").await;
    // No provider snapshot is configured, so /api/provider answers 404 on this server.
    let catalog = json!({
        "data": [
            catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high"]),
            catalog_model("opencode", "seaglass-alpha-free", "Seaglass Alpha Free", true, &["max"])
        ]
    });
    server
        .queue_catalog_responses(vec![catalog.clone(), catalog.clone()])
        .await;
    server.set_catalog(catalog).await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("catalog discovery should settle within the test timeout")
        .expect("list models");
    let mut ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "gateway/deepseek-v4.1-flash",
            "opencode/seaglass-alpha-free"
        ],
        "a missing provider route must degrade to the two-identical-catalog rule: {models:?}"
    );
}

/// AC-001 + AC-002: the provider snapshot changes while the catalog is settling, so a snapshot read
/// before the first catalog read would filter away every configured gateway model.
#[tokio::test]
async fn ac001_ac002_settled_catalog_uses_the_settled_provider_snapshot() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .set_provider_snapshot(provider_snapshot(&[("opencode", &[])]))
        .await;
    server
        .settle_provider_after_model_reads(
            2,
            provider_snapshot(&[
                ("gateway", &["deepseek-v4.1-flash", "gateway-extra"]),
                ("opencode", &[]),
            ]),
        )
        .await;
    server
        .queue_catalog_responses(vec![
            json!({"data": [catalog_model("auto-only", "auto-detected", "Auto Detected", true, &["high"])]}),
            json!({ "data": [] }),
        ])
        .await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high", "low"]),
                catalog_model("gateway", "gateway-extra", "Gateway Extra", true, &["medium"]),
                catalog_model("auto-only", "auto-detected", "Auto Detected", true, &["high"]),
                catalog_model("opencode", "seaglass-alpha-free", "Seaglass Alpha Free", true, &["max"])
            ]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("catalog discovery should settle within the test timeout")
        .expect("list models");
    let mut ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec!["gateway/deepseek-v4.1-flash", "gateway/gateway-extra"],
        "the settled catalog must keep gateway models under the settled provider snapshot: {models:?}"
    );
}

/// Builds the provider shape the installed server answers: activation and settings, with no
/// `models` field at all.
fn activation_only_provider_snapshot(ids: &[&str]) -> Value {
    json!({
        "location": { "directory": "/synthetic-workspace" },
        "data": ids
            .iter()
            .map(|id| {
                json!({
                    "id": id,
                    "name": id,
                    "activation": "enabled",
                    "settings": {},
                })
            })
            .collect::<Vec<_>>()
    })
}

#[tokio::test]
async fn real_provider_shape_without_model_maps_keeps_the_settled_catalog() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .set_provider_snapshot(activation_only_provider_snapshot(&["gateway", "opencode"]))
        .await;
    let stable = json!({
        "data": [
            catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high"]),
            catalog_model("gateway", "gateway-extra", "Gateway Extra", true, &["medium"]),
            catalog_model("opencode", "seaglass-alpha-free", "Seaglass Alpha Free", true, &["max"]),
        ]
    });
    server
        .queue_catalog_responses(vec![
            json!({
                "data": [catalog_model("auto-only", "auto-detected", "Auto Detected", true, &["high"])]
            }),
            stable.clone(),
            stable.clone(),
        ])
        .await;
    server.set_catalog(stable).await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("catalog discovery should settle within the test timeout")
        .expect("list models");
    let mut ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "gateway/deepseek-v4.1-flash",
            "gateway/gateway-extra",
            "opencode/seaglass-alpha-free",
        ],
        "a provider answer without model maps must not erase the settled catalog: {models:?}"
    );
    assert!(
        !ids.iter()
            .any(|id| id.starts_with("auto-only/") || *id == "opencode/default"),
        "transient rows and the neutral fallback must never be selectable: {models:?}"
    );
}

#[tokio::test]
async fn empty_provider_snapshot_keeps_the_stable_catalog_unfiltered() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server.set_provider_snapshot(json!({ "data": [] })).await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high"]),
                catalog_model("gateway", "disabled-model", "Disabled Model", false, &["high"]),
                catalog_model("opencode", "seaglass-alpha-free", "Seaglass Alpha Free", true, &["max"]),
                catalog_model("auto-only", "auto-detected", "Auto Detected", true, &["high"]),
            ]
        }))
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("catalog discovery should settle within the test timeout")
        .expect("list models");
    let mut ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "auto-only/auto-detected",
            "gateway/deepseek-v4.1-flash",
            "opencode/seaglass-alpha-free",
        ],
        "an empty provider snapshot means unavailable, so the stable catalog stays unfiltered: {models:?}"
    );
}

#[tokio::test]
async fn activation_only_provider_filter_that_drops_every_row_is_not_authoritative() {
    let server = start_mock("secret", vec![], "recovered final").await;
    server
        .set_provider_snapshot(activation_only_provider_snapshot(&["gateway"]))
        .await;
    let stable = json!({
        "data": [
            catalog_model("auto-only", "auto-detected", "Auto Detected", true, &["high"]),
            catalog_model("auto-only", "second-detected", "Second Detected", true, &["low"]),
        ]
    });
    server
        .queue_catalog_responses(vec![stable.clone(), stable.clone()])
        .await;
    server.set_catalog(stable).await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let models = tokio::time::timeout(Duration::from_secs(5), adapter.list_models())
        .await
        .expect("catalog discovery should settle within the test timeout")
        .expect("list models");
    let mut ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec!["auto-only/auto-detected", "auto-only/second-detected"],
        "an activation-only filter that removes every row must not replace the catalog with the fallback: {models:?}"
    );
}

// AC-003: The adapter passes each provider tool name and structured input through
// unchanged at the public event boundary. Classification is the shared core module's
// responsibility, not an adapter wire field.
#[test]
fn tool_event_passthrough_preserves_name_and_input() {
    let cases = [
        ("bash", json!({ "command": "cargo test" })),
        ("write", json!({ "filePath": "src/a.ts" })),
        ("read", json!({ "filePath": "src/a.ts" })),
        ("grep", json!({ "pattern": "needle" })),
        ("websearch", json!({ "query": "braid" })),
        ("webfetch", json!({ "url": "https://example.test/doc" })),
        ("Skill", json!({ "skill": "planning", "args": "build it" })),
        ("future_tool_xyz", json!({})),
    ];
    for (name, input) in cases {
        let event = NormalizedAgentEvent::ToolStarted {
            tool_call_id: format!("call-{name}"),
            name: name.to_owned(),
            input: input.clone(),
        };
        let value = serde_json::to_value(&event).expect("event must serialize");
        assert_eq!(value["type"], json!("tool_started"));
        assert_eq!(value["name"], json!(name), "name for {name}");
        assert_eq!(value["input"], input, "input for {name}");
    }
}

// REQ-016 / AC-022: a parent `session.tool.input.started` frame that launches a child tool is
// followed by the child session's own recorded v2 frames. The child session id is the stable run
// id, the launching tool id is the parent tool call, and the child frames become ordered subagent
// items instead of leaking into the parent's text or tool stream.
fn child_session_created() -> String {
    json!({
        "type": "session.created",
        "data": {
            "sessionID": "session-child",
            "parentID": "session-1",
            "title": "Explore the repo",
        },
    })
    .to_string()
}

/// One provider child-session announcement with an explicit id and title.
fn child_session_created_as(session_id: &str, title: &str) -> String {
    json!({
        "type": "session.created",
        "data": {
            "sessionID": session_id,
            "parentID": "session-1",
            "title": title,
        },
    })
    .to_string()
}

fn child_frame(kind: &str, data: Value) -> String {
    json!({ "type": kind, "data": data }).to_string()
}

fn child_text(delta: &str) -> String {
    child_frame(
        "session.text.delta",
        json!({ "sessionID": "session-child", "delta": delta }),
    )
}

fn child_reasoning(delta: &str) -> String {
    child_frame(
        "session.reasoning.delta",
        json!({ "sessionID": "session-child", "delta": delta }),
    )
}

fn child_tool_started(id: &str, name: &str) -> String {
    child_frame(
        "session.tool.input.started",
        json!({ "sessionID": "session-child", "id": id, "name": name, "input": {"command": "ls"} }),
    )
}

fn child_tool_succeeded(id: &str, text: &str) -> String {
    child_frame(
        "session.tool.success",
        json!({
            "sessionID": "session-child",
            "id": id,
            "content": [{"type": "text", "text": text}],
            "executed": true,
        }),
    )
}

fn child_execution_succeeded() -> String {
    child_frame(
        "session.execution.succeeded",
        json!({ "sessionID": "session-child" }),
    )
}

fn child_execution_started() -> String {
    child_frame(
        "session.execution.started",
        json!({ "sessionID": "session-child" }),
    )
}

/// One native subagent launch result that returned while the child kept running.
fn background_subagent_succeeded(id: &str, session_id: &str) -> String {
    child_frame(
        "session.tool.success",
        json!({
            "sessionID": "session-1",
            "id": id,
            "content": [{
                "type": "text",
                "text": format!(
                    "The subagent is working in the background (sessionID: {session_id})."
                ),
            }],
            "metadata": { "sessionID": session_id, "status": "running", "truncated": false },
            "executed": true,
        }),
    )
}

/// The launch announcement OpenCode v2 emits first: the tool name without any `input`.
fn parent_tool_started(id: &str, name: &str) -> String {
    child_frame(
        "session.tool.input.started",
        json!({ "sessionID": "session-1", "id": id, "name": name }),
    )
}

/// The parsed arguments OpenCode v2 emits after `input.started`: `input` without a `name`.
fn parent_tool_called(id: &str, input: Value) -> String {
    child_frame(
        "session.tool.called",
        json!({ "sessionID": "session-1", "id": id, "input": input }),
    )
}

fn parent_execution_succeeded() -> String {
    child_frame(
        "session.execution.succeeded",
        json!({ "sessionID": "session-1" }),
    )
}

/// One background-job status change for the parent session.
fn parent_job(job_id: &str, status: &str) -> String {
    parent_job_with_command(job_id, status, "pnpm verify")
}

/// One background-job status change for the parent session with an explicit command.
fn parent_job_with_command(job_id: &str, status: &str, command: &str) -> String {
    child_frame(
        "experimental.job.updated",
        json!({
            "info": {
                "id": job_id,
                "kind": "shell",
                "sessionID": "session-1",
                "status": status,
                "title": command,
                "shellID": "sh-job-1",
                "command": command,
                "time": { "started": 1 },
            }
        }),
    )
}

fn parent_execution_started() -> String {
    child_frame(
        "session.execution.started",
        json!({ "sessionID": "session-1" }),
    )
}

/// One subagent background-job status change; it belongs to the child-session tracker, not a task.
fn parent_subagent_job(job_id: &str, status: &str) -> String {
    child_frame(
        "experimental.job.updated",
        json!({
            "info": {
                "id": job_id,
                "kind": "subagent",
                "sessionID": "session-1",
                "status": status,
                "title": "Explore the repo",
                "childSessionID": "session-child",
                "agent": "explore",
                "time": { "started": 1 },
            }
        }),
    )
}

fn subagent_items(events: &[NormalizedAgentEvent], subagent_id: &str) -> Vec<NormalizedAgentEvent> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                NormalizedAgentEvent::SubagentItem { subagent_id: id, .. } if id == subagent_id
            )
        })
        .cloned()
        .collect()
}

/// Fields one emitted background task update carries, for order-preserving assertions.
#[derive(Debug, PartialEq)]
struct TaskUpdate {
    job_id: String,
    title: Option<String>,
    command: Option<String>,
    output_preview: Option<String>,
    status: BackgroundTaskStatus,
}

fn background_job_updates(events: &[NormalizedAgentEvent]) -> Vec<TaskUpdate> {
    events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::BackgroundJobUpdated {
                job_id,
                title,
                command,
                output_preview,
                status,
            } => Some(TaskUpdate {
                job_id: job_id.clone(),
                title: title.clone(),
                command: command.clone(),
                output_preview: output_preview.clone(),
                status: *status,
            }),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn ac022_child_session_frames_stream_ordered_subagent_items_and_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called(
                "tool-task-1",
                json!({ "prompt": "Inspect the repo", "description": "Explore the repo" }),
            ),
            child_session_created(),
            child_reasoning("child reasoning"),
            child_text("child answer"),
            child_tool_started("child-tool-1", "shell"),
            child_tool_succeeded("child-tool-1", "listed files"),
            child_execution_succeeded(),
            child_frame(
                "session.tool.success",
                json!({
                    "sessionID": "session-1",
                    "id": "tool-task-1",
                    "content": [{"type": "text", "text": "child finished"}],
                    "executed": true,
                }),
            ),
            parent_execution_succeeded(),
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
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                title,
                prompt,
                capabilities,
            } => Some((
                subagent_id.clone(),
                parent_tool_call_id.clone(),
                title.clone(),
                prompt.clone(),
                capabilities.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        started.len(),
        1,
        "one launching tool frame must start exactly one child run: {events:?}"
    );
    let (subagent_id, parent_tool_call_id, title, prompt, capabilities) = started[0].clone();
    assert_eq!(
        parent_tool_call_id.as_deref(),
        Some("tool-task-1"),
        "the child run must be tied to the parent tool call"
    );
    assert!(
        title.contains("Explore"),
        "the child run keeps the provider title: {title}"
    );
    assert!(
        prompt.contains("Inspect the repo"),
        "the child run keeps the launch prompt: {prompt}"
    );
    assert!(
        capabilities.native_child_events,
        "a child that streams items advertises native child events"
    );

    let items = subagent_items(&events, &subagent_id);
    let kinds: Vec<SubagentItemKind> = items
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentItem { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        &kinds[..3],
        &[
            SubagentItemKind::Reasoning,
            SubagentItemKind::Message,
            SubagentItemKind::Tool
        ],
        "child items arrive in provider order: {events:?}"
    );
    assert!(
        kinds[3..]
            .iter()
            .all(|kind| *kind == SubagentItemKind::Tool),
        "only further child tool evidence may follow: {kinds:?}"
    );
    let texts: Vec<&str> = items
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentItem { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts[0], "child reasoning");
    assert_eq!(texts[1], "child answer");
    assert!(
        texts[2].contains("shell"),
        "the child tool item keeps its tool evidence: {texts:?}"
    );
    assert_eq!(
        texts.iter().filter(|text| **text == "child answer").count(),
        1,
        "a child item already present must not be duplicated: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "child answer"
        )),
        "child text must not leak into the parent answer: {events:?}"
    );

    let completed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                ..
            } => Some((subagent_id.clone(), *status, result_preview.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed.len(),
        1,
        "the child must reach exactly one terminal state: {events:?}"
    );
    assert_eq!(completed[0].0, subagent_id);
    assert_eq!(completed[0].1, SubagentStatus::Completed);
    assert!(
        completed[0]
            .2
            .as_deref()
            .is_some_and(|preview| preview.contains("child finished")),
        "the completed run reports its result preview: {completed:?}"
    );
}

#[tokio::test]
async fn ac023_child_approval_replies_to_the_child_session_transport() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called("tool-task-1", json!({ "prompt": "Inspect the repo" })),
            child_session_created(),
            child_text("child answer"),
            child_frame(
                "permission.asked",
                json!({
                    "id": "perm-child",
                    "sessionID": "session-child",
                    "action": "bash",
                    "resources": ["rm -rf build"],
                }),
            ),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start attached turn");

    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut answered = false;
        while let Some(event) = rx.recv().await {
            if !answered
                && let NormalizedAgentEvent::ChildApprovalRequested { request_id, .. } = &event
            {
                adapter
                    .respond_approval(&handle, request_id, approved_once())
                    .await
                    .expect("a live child approval answers through the parent transport");
                answered = true;
            }
            let terminal = matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("the turn reaches its terminal event");

    let request = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id,
                request_id,
                kind,
                request,
            } => {
                assert_eq!(*kind, ApprovalKind::ToolApproval);
                assert_eq!(request.command.as_deref(), Some("rm -rf build"));
                Some((subagent_id.clone(), request_id.clone()))
            }
            _ => None,
        })
        .expect("the child permission frame raises a child approval");
    assert!(!request.0.is_empty(), "the child approval names its run");
    assert_eq!(request.1, "perm-child");
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::SubagentItem { text, .. } if text == "child answer"
        )),
        "approval routing keeps the child stream alive: {events:?}"
    );

    let requests = server.state.requests.lock().await;
    let reply = requests
        .iter()
        .find(|request| request.path == "/api/session/session-child/permission/perm-child/reply")
        .unwrap_or_else(|| {
            panic!("the reply must target the child session transport: {requests:?}")
        });
    let body: Value = serde_json::from_str(&reply.body).expect("reply body is JSON");
    assert_eq!(
        body["decision"],
        json!("once"),
        "the approval decision travels to the provider: {body}"
    );
}

fn approved_once() -> ApprovalDecision {
    ApprovalDecision {
        outcome: ApprovalOutcome::Approved,
        ..Default::default()
    }
}

#[tokio::test]
async fn ac033_late_child_approval_is_not_routed_to_the_live_transport() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called("tool-task-1", json!({ "prompt": "Inspect the repo" })),
            child_session_created(),
            child_execution_succeeded(),
            child_frame(
                "permission.asked",
                json!({
                    "id": "perm-late",
                    "sessionID": "session-child",
                    "action": "bash",
                    "resources": ["rm -rf build"],
                }),
            ),
            parent_execution_succeeded(),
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
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;

    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ChildApprovalRequested { request_id, .. }
                if request_id == "perm-late"
        )),
        "an approval for an ended child run is not raised: {events:?}"
    );
    let refused = adapter
        .respond_approval(&handle, "perm-late", approved_once())
        .await;
    assert!(
        refused.is_err(),
        "a late child approval must be refused instead of routed: {refused:?}"
    );
    let requests = server.state.requests.lock().await;
    assert!(
        !requests
            .iter()
            .any(|request| request.path.contains("perm-late")),
        "no provider transport call may carry a late child approval: {requests:?}"
    );
}

#[tokio::test]
async fn ac023_child_steer_and_cancel_post_to_the_child_session_endpoints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called("tool-task-1", json!({ "prompt": "Inspect the repo" })),
            child_session_created(),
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
        .expect("start attached turn");
    let subagent_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::SubagentStarted { subagent_id, .. }) => {
                    return subagent_id;
                }
                Some(_) => {}
                None => panic!("event stream closed before the child started"),
            }
        }
    })
    .await
    .expect("the child session should announce its run");
    assert_eq!(subagent_id, "session-child");

    adapter
        .steer_subagent(&handle, &subagent_id, "focus on the parser")
        .await
        .expect("a live child accepts a steer prompt");
    adapter
        .cancel_subagent(&handle, &subagent_id)
        .await
        .expect("a live child accepts a cancel interrupt");

    let requests = server.state.requests.lock().await;
    let prompt = requests
        .iter()
        .find(|request| request.path == "/api/session/session-child/prompt")
        .unwrap_or_else(|| panic!("the steer must prompt the child session: {requests:?}"));
    let body: Value = serde_json::from_str(&prompt.body).expect("steer body is JSON");
    assert_eq!(
        body,
        json!({ "text": "focus on the parser" }),
        "the steer text travels to the child session prompt"
    );
    let interrupt = requests
        .iter()
        .find(|request| request.path == "/api/session/session-child/interrupt")
        .unwrap_or_else(|| panic!("the cancel must interrupt the child session: {requests:?}"));
    assert!(
        interrupt.body.is_empty(),
        "an interrupt carries no body: {}",
        interrupt.body
    );
}

#[test]
fn ac023_opencode_capabilities_report_native_child_events_and_controls() {
    let capabilities = OpenCodeAdapter::new().capabilities();
    assert!(
        capabilities.supports_subagent_events,
        "child session frames normalize to subagent events"
    );
    assert!(
        capabilities.supports_subagent_steer,
        "a child session accepts a new prompt"
    );
    assert!(
        capabilities.supports_subagent_cancel,
        "a child session accepts an interrupt"
    );
    assert!(
        capabilities.supports_child_approval,
        "a child session raises its own permission request"
    );
    assert!(
        capabilities.supports_session_fork,
        "the adapter implements session fork"
    );
    assert_eq!(
        capabilities.permission_modes,
        vec![
            PermissionMode::Supervised,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::FullAccess,
        ]
    );
}

#[tokio::test]
async fn session_compacted_event_normalizes_to_shared_compaction_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.compacted","data":{"sessionID":"session-1"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}})
                .to_string(),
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
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;
    let compaction = events
        .iter()
        .find(|event| {
            serde_json::to_value(event)
                .ok()
                .is_some_and(|value| value["type"] == json!("context_compacted"))
        })
        .unwrap_or_else(|| panic!("session.compacted must normalize: {events:?}"));
    let value = serde_json::to_value(compaction).expect("compaction event json");
    assert_eq!(value["failed"], json!(false));
    assert!(value["before_tokens"].is_null(), "{value}");
    assert!(value["after_tokens"].is_null(), "{value}");
}

#[tokio::test]
async fn session_creation_sends_permission_rules_per_mode() {
    let cases = [
        (
            PermissionMode::Supervised,
            json!([
                { "action": "*", "resource": "*", "effect": "ask" },
                { "action": "browser", "resource": "*", "effect": "deny" },
                { "action": "skill", "resource": "browser", "effect": "deny" },
            ]),
        ),
        (
            PermissionMode::AutoAcceptEdits,
            json!([
                { "action": "*", "resource": "*", "effect": "ask" },
                { "action": "edit", "resource": "*", "effect": "allow" },
                { "action": "browser", "resource": "*", "effect": "deny" },
                { "action": "skill", "resource": "browser", "effect": "deny" },
            ]),
        ),
        (
            PermissionMode::FullAccess,
            json!([
                { "action": "*", "resource": "*", "effect": "allow" },
                { "action": "browser", "resource": "*", "effect": "deny" },
                { "action": "skill", "resource": "browser", "effect": "deny" },
            ]),
        ),
        (
            PermissionMode::Unknown,
            json!([
                { "action": "*", "resource": "*", "effect": "ask" },
                { "action": "browser", "resource": "*", "effect": "deny" },
                { "action": "skill", "resource": "browser", "effect": "deny" },
            ]),
        ),
    ];
    for (index, (mode, expected_permissions)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = start_mock(
            &format!("secret-{index}"),
            vec![
                json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}})
                    .to_string(),
            ],
            "recovered final",
        )
        .await;
        let adapter = OpenCodeAdapter::new()
            .with_server_url(server.url.clone())
            .with_password(format!("secret-{index}"));
        let mut turn = ctx(dir.path(), None);
        turn.permission_mode = mode;
        let (tx, mut rx) = mpsc::channel(64);
        adapter.start_turn(turn, tx).await.expect("start turn");
        let _events = collect_to_completion(&mut rx).await;
        let requests = server.state.requests.lock().await;
        let create = requests
            .iter()
            .find(|request| request.method == "POST" && request.path == "/api/session")
            .unwrap_or_else(|| panic!("session create not recorded for {mode:?}: {requests:?}"));
        let body: Value = serde_json::from_str(&create.body).expect("create body json");
        assert_eq!(
            body.get("permissions"),
            Some(&expected_permissions),
            "permission rules sent for {mode:?}: {body}"
        );
    }
}

#[tokio::test]
async fn restart_ignores_stale_interrupt_until_new_inbox_is_delivered() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Mirrors real OpenCode v2 restart-active timing on a shared session: the prompt returns an
    // inbox id (`data.id`), the previous execution's trailing delta and `execution.interrupted`
    // arrive on the new SSE stream before `session.inbox.delivered` for the new prompt, and only
    // frames after that delivery belong to the restarted turn.
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.inbox.enqueued","data":{"sessionID":"session-1","inboxID":"msg_turn2"}}).to_string(),
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-old","ordinal":0,"delta":"stale-old-output"}}).to_string(),
            json!({"type":"session.execution.interrupted","data":{"sessionID":"session-1","reason":"user"}}).to_string(),
            json!({"type":"session.execution.started","data":{"sessionID":"session-1"}}).to_string(),
            json!({"type":"session.inbox.delivered","data":{"sessionID":"session-1","inboxID":"msg_turn2"}}).to_string(),
            json!({"type":"session.step.started","data":{"sessionID":"session-1","assistantMessageID":"msg-new"}}).to_string(),
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-new","ordinal":0,"delta":"fresh answer"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    server.state.prompt_responses.lock().await.push_back(json!({
        "data": {
            "id": "msg_turn2",
            "sessionID": "session-1",
            "type": "user",
            "delivery": "steer",
        }
    }));

    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    let mut restarted = ctx(dir.path(), Some("session-1"));
    restarted.turn_id = "turn-2".to_owned();
    adapter
        .start_turn(restarted, tx)
        .await
        .expect("start restarted turn");

    let events = collect_to_completion(&mut rx).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "stale interrupt from prior execution must not fail the restarted turn: {events:?}"
    );
    let texts: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        vec!["fresh answer"],
        "only text emitted after inbox delivery belongs to the restarted turn: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "restarted turn must complete normally after stale interrupt: {events:?}"
    );
}

#[tokio::test]
async fn prompt_cancelled_before_delivery_fails_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.inbox.enqueued","data":{"sessionID":"session-1","inboxID":"msg_cancel"}}).to_string(),
            json!({"type":"session.inbox.cancelled","data":{"sessionID":"session-1","inboxID":"msg_cancel"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    server.state.prompt_responses.lock().await.push_back(json!({
        "data": {
            "id": "msg_cancel",
            "sessionID": "session-1",
            "type": "user",
            "delivery": "steer",
        }
    }));

    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), Some("session-1")), tx)
        .await
        .expect("start turn whose inbox item gets cancelled");

    let events = collect_to_completion(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnFailed { error_code, .. }
                if error_code == "execution_interrupted"
        )),
        "cancelling the submitted inbox item before delivery must fail the turn: {events:?}"
    );
}

#[tokio::test]
async fn cancel_then_restart_without_inbox_id_ignores_one_stale_interrupt() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Turn 1 starts on `session-1` and stays open until cancelled.
    let server = start_mock(
        "secret",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"working"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    server
        .state
        .interrupt_responses
        .lock()
        .await
        .push_back(json!({ "interrupted": true }));

    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx1, mut rx1) = mpsc::channel(64);
    let mut turn1 = ctx(dir.path(), None);
    turn1.turn_id = "turn-1".to_owned();
    let handle1 = adapter.start_turn(turn1, tx1).await.expect("start turn 1");
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(event) = rx1.recv().await {
            if matches!(event, NormalizedAgentEvent::TextDelta { .. }) {
                break;
            }
        }
    })
    .await
    .expect("turn 1 should stream before cancel");

    adapter.cancel(&handle1).await.expect("cancel turn 1");

    // Turn 2 restarts on the same session without `data.id` in the prompt answer; the server
    // still emits Turn 1's trailing `session.execution.interrupted` first, followed by Turn 2.
    *server.state.script.lock().await = vec![
        json!({"type":"session.execution.interrupted","data":{"sessionID":"session-1","reason":"user"}}).to_string(),
        json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-2","ordinal":0,"delta":"restarted ok"}}).to_string(),
        json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
    ];
    let (tx2, mut rx2) = mpsc::channel(64);
    let mut turn2 = ctx(dir.path(), Some("session-1"));
    turn2.turn_id = "turn-2".to_owned();
    adapter.start_turn(turn2, tx2).await.expect("start turn 2");

    let events = collect_to_completion(&mut rx2).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "fallback gate must swallow one leading stale interrupt after cancel: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "restarted ok"
        )),
        "turn 2 output was lost after stale interrupt: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn 2 must complete normally: {events:?}"
    );
}

// A parent `session.execution.succeeded` that arrives while the delegated child session is still
// live must not end the turn: the child keeps streaming and the turn completes only at the parent's
// next execution terminal.
#[tokio::test]
async fn parent_completion_waits_for_a_live_child_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            child_frame(
                "session.text.delta",
                json!({ "sessionID": "session-1", "delta": "first parent answer" }),
            ),
            child_session_created(),
            parent_execution_succeeded(),
            child_text("late child work"),
            child_execution_succeeded(),
            child_frame(
                "session.text.delta",
                json!({ "sessionID": "session-1", "delta": "wake answer" }),
            ),
            parent_execution_succeeded(),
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
        .expect("start live-child turn");
    let events = collect_to_completion(&mut rx).await;

    let completions: Vec<_> = events
        .iter()
        .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .collect();
    assert_eq!(
        completions.len(),
        1,
        "the turn must complete exactly once: {events:?}"
    );
    let late_child_index = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::SubagentItem { subagent_id, text, .. }
                    if subagent_id == "session-child" && text == "late child work"
            )
        })
        .unwrap_or_else(|| panic!("the late child item was lost: {events:?}"));
    let completion_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .expect("the turn completed");
    assert!(
        late_child_index < completion_index,
        "the late child item must precede the completion: {events:?}"
    );
    let child_completions: Vec<usize> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            NormalizedAgentEvent::SubagentCompleted { subagent_id, .. }
                if subagent_id == "session-child" =>
            {
                Some(index)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        child_completions.len(),
        1,
        "the child must complete once: {events:?}"
    );
    assert!(
        child_completions[0] > late_child_index,
        "the child was completed at the first parent success: {events:?}"
    );

    // `collect_to_completion` stops at the first terminal, so drain the channel to prove the
    // completion was published exactly once.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
                    | NormalizedAgentEvent::AuthRequired { .. }
            ),
            "the turn reached a second terminal event: {event:?}"
        );
    }
}

// The parent's wake run streams into the same turn: its text arrives before the single completion.
#[tokio::test]
async fn wake_run_text_joins_the_same_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            child_session_created(),
            parent_execution_succeeded(),
            child_text("late child work"),
            child_execution_succeeded(),
            child_frame(
                "session.text.delta",
                json!({ "sessionID": "session-1", "delta": "wake output" }),
            ),
            parent_execution_succeeded(),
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
        .expect("start wake-run turn");
    let events = collect_to_completion(&mut rx).await;

    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the turn must complete exactly once: {events:?}"
    );
    let wake_index = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::TextDelta { text, .. } if text == "wake output"
            )
        })
        .unwrap_or_else(|| panic!("the wake run text was lost: {events:?}"));
    let completion_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .expect("the turn completed");
    assert!(
        wake_index < completion_index,
        "the wake run text must belong to the same turn: {events:?}"
    );
}

// A background job can outlive the execution that started it, but it no longer holds the turn open:
// the parent's success completes the turn immediately, late job updates still arrive on the same
// sender, and a later wake run cannot reopen the completed turn.
#[tokio::test]
async fn background_job_does_not_hold_the_turn_open_and_late_updates_arrive() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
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
        .expect("start background-job turn");

    let started = Instant::now();
    let events = collect_to_completion(&mut rx).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a live background job must not delay TurnCompleted: {:?}",
        started.elapsed()
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the turn completes once with a live job: {events:?}"
    );
    let updates = background_job_updates(&events);
    assert_eq!(
        updates.last().map(|update| update.status),
        Some(BackgroundTaskStatus::Running),
        "the running job update precedes TurnCompleted: {events:?}"
    );

    // The job terminal frame arrives after TurnCompleted and is still forwarded on the same sender.
    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("the sender closed before the late job update arrived"),
            }
        }
    })
    .await
    .expect("the late job terminal update should arrive after TurnCompleted");
    assert_eq!(late.job_id, "job-1");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);

    // The provider's later wake run must not reopen the completed turn or emit its text.
    server.send(parent_execution_started());
    server.send(parent_job("job-1", "completed"));
    server.send(child_frame(
        "session.text.delta",
        json!({ "sessionID": "session-1", "delta": "wake output" }),
    ));
    server.send(parent_execution_succeeded());
    let _ = tokio::time::timeout(Duration::from_millis(300), async {
        while let Some(event) = rx.recv().await {
            assert!(
                !matches!(
                    event,
                    NormalizedAgentEvent::TextDelta { .. }
                        | NormalizedAgentEvent::TurnCompleted { .. }
                        | NormalizedAgentEvent::TurnFailed { .. }
                        | NormalizedAgentEvent::AuthRequired { .. }
                ),
                "a late wake run reopened the completed turn: {event:?}"
            );
        }
    })
    .await;
}

// A service job that completes after its turn ended never requests a wake turn: its terminal
// update still reaches the host, and the watcher ends the stream promptly once no live job remains.
#[tokio::test]
async fn service_background_job_completion_does_not_request_a_wake_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_job_with_command("job-svc", "running", "pnpm dev"),
            parent_execution_succeeded(),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_watchdog_timeouts(
            Duration::from_millis(60),
            Duration::from_millis(60),
            Duration::from_millis(60),
        );
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start service-job wake turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "source turn should complete while its service job runs: {events:?}"
    );

    server.send(parent_job_with_command("job-svc", "completed", "pnpm dev"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("event stream closed before the job completion arrived"),
            }
        }
    })
    .await
    .expect("job terminal update should arrive");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);

    // A wake execution starts on the provider even though the service job must not wake the host.
    server.send(parent_execution_started());
    server.send(child_frame(
        "session.text.delta",
        json!({
            "sessionID": "session-1",
            "assistantMessageID": "msg-wake-svc",
            "ordinal": 0,
            "delta": "service wake output",
        }),
    ));
    server.send(parent_execution_succeeded());

    let remaining = tokio::time::timeout(Duration::from_secs(2), async {
        let mut seen = Vec::new();
        while let Some(event) = rx.recv().await {
            seen.push(event);
        }
        seen
    })
    .await
    .expect("the service job must not keep the turn stream open for a wake");
    assert!(
        !remaining
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::WakeRequested { .. })),
        "a service background job must not request a wake turn: {remaining:?}"
    );
}

// A background job that completes after its turn ended and wakes the provider session opens a
// new turn attached to that wake execution; buffered wake frames stream into the new turn without
// another prompt or reopening the old turn.
#[tokio::test]
async fn background_job_completion_wakes_after_turn_end_and_attach_streams_new_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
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
        .expect("start background-job wake turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "source turn should complete while its job runs: {events:?}"
    );

    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("event stream closed before the job completion arrived"),
            }
        }
    })
    .await
    .expect("job terminal update should arrive");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);

    // The provider starts a waking execution and streams its frames before the host attaches.
    server.send(parent_execution_started());
    server.send(child_frame(
        "session.text.delta",
        json!({
            "sessionID": "session-1",
            "assistantMessageID": "msg-wake",
            "ordinal": 0,
            "delta": "wake output",
        }),
    ));
    server.send(parent_tool_started("wake-tool-1", "shell"));
    server.send(parent_tool_called(
        "wake-tool-1",
        json!({ "command": "claude --version" }),
    ));
    server.send(child_frame(
        "session.tool.success",
        json!({
            "sessionID": "session-1",
            "id": "wake-tool-1",
            "content": [{ "type": "text", "text": "2.1.356" }],
            "executed": true,
        }),
    ));
    server.send(parent_execution_succeeded());

    let wake_key = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::WakeRequested {
                    wake_key,
                    provider_session_id,
                }) => {
                    assert_eq!(provider_session_id, "session-1");
                    return wake_key;
                }
                Some(_) => {}
                None => panic!("event stream closed before WakeRequested"),
            }
        }
    })
    .await
    .expect("wake execution should request a new turn");

    let mut wake_ctx = ctx(dir.path(), Some("session-1"));
    wake_ctx.turn_id = "turn-wake".to_owned();
    let (wake_tx, mut wake_rx) = mpsc::channel(64);
    adapter
        .attach_wake(&wake_key, wake_ctx, wake_tx)
        .await
        .expect("wake turn should attach to the buffered execution");
    let wake_events = collect_to_completion(&mut wake_rx).await;
    assert!(
        wake_events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnStarted { provider_session_id: Some(id) }
                if id == "session-1"
        )),
        "wake turn should report the same provider session: {wake_events:?}"
    );
    assert!(
        wake_events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "wake output"
        )),
        "buffered wake text should stream into the new turn: {wake_events:?}"
    );
    assert!(
        wake_events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolCompleted { tool_call_id, output_preview, .. }
                if tool_call_id == "wake-tool-1"
                    && output_preview.as_deref() == Some("2.1.356")
        )),
        "buffered wake tool should stream into the new turn: {wake_events:?}"
    );
    assert!(
        wake_events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "wake turn should complete: {wake_events:?}"
    );
    let prompt_count = server
        .state
        .requests
        .lock()
        .await
        .iter()
        .filter(|request| request.path.ends_with("/prompt"))
        .count();
    assert_eq!(
        prompt_count, 1,
        "attaching a wake turn must not send another provider prompt"
    );
}

// A wake run whose buffered frames exceed the bounded adapter buffer fails the new turn explicitly
// instead of silently dropping provider output.
#[tokio::test]
async fn wake_attach_buffer_overflow_fails_new_turn_explicitly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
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
        .expect("start overflow wake turn");
    let _ = collect_to_completion(&mut rx).await;
    server.send(parent_job("job-1", "completed"));
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx.recv().await {
            if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                && update.status == BackgroundTaskStatus::Completed
            {
                return;
            }
        }
    })
    .await
    .expect("job completion arrived");
    server.send(parent_execution_started());
    let wake_key = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(NormalizedAgentEvent::WakeRequested { wake_key, .. }) = rx.recv().await {
                return wake_key;
            }
        }
    })
    .await
    .expect("wake request arrived");
    server.send(child_frame(
        "session.text.delta",
        json!({
            "sessionID": "session-1",
            "assistantMessageID": "msg-huge",
            "ordinal": 0,
            "delta": "x".repeat(4 * 1024 * 1024 + 1024),
        }),
    ));
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mut wake_ctx = ctx(dir.path(), Some("session-1"));
    wake_ctx.turn_id = "turn-overflow".to_owned();
    let (wake_tx, mut wake_rx) = mpsc::channel(64);
    adapter
        .attach_wake(&wake_key, wake_ctx, wake_tx)
        .await
        .expect("wake attaches to report overflow");
    let events = collect_to_completion(&mut wake_rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnFailed { error_code, .. }
                if error_code == "wake_buffer_overflow"
        )),
        "an overflowed wake buffer must fail explicitly: {events:?}"
    );
}

// A user-cancelled background job never opens a wake turn after the source turn completes.
#[tokio::test]
async fn cancelled_background_job_does_not_request_a_wake_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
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
        .expect("start cancelled-job wake turn");
    let _ = collect_to_completion(&mut rx).await;
    server.send(parent_job("job-1", "cancelled"));
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx.recv().await {
            if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                && update.status == BackgroundTaskStatus::Cancelled
            {
                return;
            }
        }
    })
    .await
    .expect("cancelled job update should arrive");
    let unexpectedly_woke = tokio::time::timeout(Duration::from_millis(300), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, NormalizedAgentEvent::WakeRequested { .. }) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(
        !unexpectedly_woke,
        "a cancelled background job must not request a wake turn"
    );
}

// A background job that never wakes the session no longer requires a wake grace: the turn completes
// as soon as the parent execution succeeds and the job's late terminal update is still delivered.
#[tokio::test]
async fn parent_completes_without_wake_grace_when_a_background_job_never_wakes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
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
        .expect("start background-job grace turn");

    let started = Instant::now();
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let Some(event) = rx.recv().await else {
                panic!("the event stream closed before the turn completed");
            };
            let terminal = matches!(
                event,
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
    .expect("the turn should complete immediately without a wake grace");

    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the turn waited for the old 5s wake grace: {:?}",
        started.elapsed()
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the turn must publish one completion: {events:?}"
    );
    let updates = background_job_updates(&events);
    assert_eq!(
        updates.len(),
        1,
        "the running update precedes completion: {events:?}"
    );
    assert_eq!(updates[0].status, BackgroundTaskStatus::Running);

    // The job ends later without waking the session; its terminal update still reaches the sender.
    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("the event stream closed before the job completion arrived"),
            }
        }
    })
    .await
    .expect("the job completion update should still arrive after TurnCompleted");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);
}

// A live background job must not produce a silence failure, either before or after the turn's
// immediate completion: the watchdog stops at TurnCompleted and never fails the turn for the job.
#[tokio::test]
async fn live_background_job_produces_no_failure_after_parent_success() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_watchdog_timeouts(
            Duration::from_millis(60),
            Duration::from_millis(60),
            Duration::from_millis(60),
        );
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start background-job watchdog turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "parent success should complete with a live job: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "the turn must not fail while the job runs: {events:?}"
    );

    // Drain longer than the 60ms streaming budget; no failure or second terminal may appear.
    let _ = tokio::time::timeout(Duration::from_millis(250), async {
        while let Some(event) = rx.recv().await {
            assert!(
                !matches!(
                    event,
                    NormalizedAgentEvent::TurnCompleted { .. }
                        | NormalizedAgentEvent::TurnFailed { .. }
                        | NormalizedAgentEvent::AuthRequired { .. }
                ),
                "the watchdog or a late frame ended the turn again: {event:?}"
            );
        }
    })
    .await;

    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("the sender closed before the job completion arrived"),
            }
        }
    })
    .await
    .expect("the job completion update should still arrive");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);
}

// A provider background job reports one normalized task update per status change, carrying only the
// fields the provider actually sent.
#[tokio::test]
async fn background_job_status_changes_emit_task_updates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_job("job-1", "running"),
            parent_job("job-1", "completed"),
            parent_execution_succeeded(),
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
        .expect("start background-job update turn");
    let events = collect_to_completion(&mut rx).await;

    let updates = background_job_updates(&events);
    assert_eq!(
        updates.len(),
        2,
        "one task update per job status change: {events:?}"
    );
    let running = &updates[0];
    assert_eq!(running.job_id, "job-1");
    assert_eq!(running.title.as_deref(), Some("pnpm verify"));
    assert_eq!(running.command.as_deref(), Some("pnpm verify"));
    assert_eq!(
        running.output_preview, None,
        "the frame carries no output to invent"
    );
    assert_eq!(
        running.status,
        BackgroundTaskStatus::Running,
        "the first frame reports the job running"
    );

    let completed = &updates[1];
    assert_eq!(completed.job_id, "job-1");
    assert_eq!(completed.title.as_deref(), Some("pnpm verify"));
    assert_eq!(completed.command.as_deref(), Some("pnpm verify"));
    assert_eq!(
        completed.status,
        BackgroundTaskStatus::Completed,
        "the terminal frame completes the job"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the task updates must not disturb turn completion: {events:?}"
    );
}

// A job the provider ended in its error state is a failed task, not a completed one.
#[tokio::test]
async fn failed_background_job_emits_a_failed_task_update() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_job("job-1", "running"),
            parent_job("job-1", "error"),
            parent_execution_succeeded(),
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
        .expect("start failed background-job turn");
    let events = collect_to_completion(&mut rx).await;

    let updates = background_job_updates(&events);
    assert_eq!(updates.len(), 2, "running then failed: {events:?}");
    assert_eq!(updates[0].status, BackgroundTaskStatus::Running);
    assert_eq!(
        updates[1].status,
        BackgroundTaskStatus::Failed,
        "the provider's error state is a failure"
    );
}

// A job the provider cancelled is a cancelled task, not a completed one.
#[tokio::test]
async fn cancelled_background_job_emits_a_cancelled_task_update() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_job("job-1", "running"),
            parent_job("job-1", "cancelled"),
            parent_execution_succeeded(),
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
        .expect("start cancelled background-job turn");
    let events = collect_to_completion(&mut rx).await;

    let updates = background_job_updates(&events);
    assert_eq!(updates.len(), 2, "running then cancelled: {events:?}");
    assert_eq!(updates[0].status, BackgroundTaskStatus::Running);
    assert_eq!(
        updates[1].status,
        BackgroundTaskStatus::Cancelled,
        "the provider's cancelled state stays cancelled"
    );
}

// After a turn completes while a background job is still live, a graceful cancel uses the adapter
// job registry, clears the job from adapter/runtime state, and exits the detached watcher without
// waiting for a provider terminal frame.
#[tokio::test]
async fn cancel_background_task_after_turn_completion_clears_detached_watcher() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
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
        .expect("start completed background-job turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete with the job live: {events:?}"
    );

    adapter
        .cancel_background_task(&handle, "job-1")
        .await
        .expect("graceful cancel after turn completion");
    let requests = server.state.requests.lock().await;
    assert!(
        requests
            .iter()
            .any(|entry| entry.path == "/api/experimental/job/job-1/cancel"),
        "cancel must post the job endpoint: {requests:?}"
    );
    drop(requests);

    // No provider terminal frame is needed to clear adapter state: a late frame must not produce a
    // second update or reopen the completed turn.
    server.send(parent_job("job-1", "completed"));
    let _ = tokio::time::timeout(Duration::from_millis(300), async {
        while let Some(event) = rx.recv().await {
            assert!(
                background_job_updates(std::slice::from_ref(&event)).is_empty()
                    && !matches!(
                        event,
                        NormalizedAgentEvent::TurnCompleted { .. }
                            | NormalizedAgentEvent::TurnFailed { .. }
                            | NormalizedAgentEvent::AuthRequired { .. }
                    ),
                "cancel must clear adapter state without a terminal frame: {event:?}"
            );
        }
    })
    .await;
}

// A graceful cancel after the owning turn runtime was pruned from the turn table still resolves its
// endpoint through the adapter-level job registry.
#[tokio::test]
async fn cancel_background_task_uses_registry_after_turn_runtime_removed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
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
        .expect("start turn to prune");
    let _events = collect_to_completion(&mut rx).await;
    // Fill the turn table past its 64-turn capacity so the owning runtime is evicted before the
    // job is cancelled; the adapter job registry must still resolve the job endpoint.
    *server.state.script.lock().await = vec![parent_execution_succeeded()];
    for index in 0..64 {
        let mut filler = ctx(dir.path(), None);
        filler.turn_id = format!("prune-filler-{index}");
        let (filler_tx, mut filler_rx) = mpsc::channel(64);
        adapter
            .start_turn(filler, filler_tx)
            .await
            .expect("start filler turn");
        let _ = collect_to_completion(&mut filler_rx).await;
    }

    adapter
        .cancel_background_task(&handle, "job-1")
        .await
        .expect("cancel must resolve the job through the adapter registry");
    let requests = server.state.requests.lock().await;
    assert!(
        requests
            .iter()
            .any(|entry| entry.path == "/api/experimental/job/job-1/cancel"),
        "the registry endpoint must be posted: {requests:?}"
    );
}

// A new turn on the same OpenCode session must not duplicate a tracked job update from the previous
// turn's detached watcher.
#[tokio::test]
async fn new_turn_on_same_session_does_not_inherit_old_job_updates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("secret", Vec::new(), "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx1, mut rx1) = mpsc::channel(64);
    let handle1 = adapter
        .start_turn(ctx(dir.path(), None), tx1)
        .await
        .expect("start first turn");
    let _session = wait_started(&mut rx1).await;
    server.send(parent_job("job-1", "running"));
    server.send(parent_execution_succeeded());
    let first = collect_to_completion(&mut rx1).await;
    assert_eq!(background_job_updates(&first).len(), 1, "{first:?}");

    let (tx2, mut rx2) = mpsc::channel(64);
    let mut second_ctx = ctx(dir.path(), Some("session-1"));
    second_ctx.turn_id = "turn-second".to_owned();
    let handle2 = adapter
        .start_turn(second_ctx, tx2)
        .await
        .expect("start second turn on same session");
    wait_started(&mut rx2).await;

    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let event = rx1
                .recv()
                .await
                .expect("first sender stays open for job update");
            if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop() {
                break update;
            }
        }
    })
    .await
    .expect("the owning turn's watcher should emit the job completion");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);
    if let Ok(event) = tokio::time::timeout(Duration::from_millis(200), rx2.recv()).await {
        panic!("the second turn inherited an old-turn job event: {event:?}");
    }
    adapter.cancel(&handle2).await.expect("cancel second turn");
    adapter.cancel(&handle1).await.expect("cancel first turn");
}

// A new user turn on the same OpenCode session is not a provider background wake while the
// previous turn's job is still running: its execution.started must not emit WakeRequested.
#[tokio::test]
async fn new_user_turn_during_live_background_job_is_not_a_provider_wake() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx1, mut rx1) = mpsc::channel(64);
    let mut first_ctx = ctx(dir.path(), None);
    first_ctx.turn_id = "turn-1".to_owned();
    let handle1 = adapter
        .start_turn(first_ctx, tx1)
        .await
        .expect("start first turn");
    let first = collect_to_completion(&mut rx1).await;
    assert!(
        first
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "first turn should complete while its job is live: {first:?}"
    );

    *server.state.script.lock().await = Vec::new();
    let (tx2, mut rx2) = mpsc::channel(64);
    let mut second_ctx = ctx(dir.path(), Some("session-1"));
    second_ctx.turn_id = "turn-2".to_owned();
    let handle2 = adapter
        .start_turn(second_ctx, tx2)
        .await
        .expect("start second turn");
    wait_started(&mut rx2).await;
    server.send(parent_execution_started());
    let woke = tokio::time::timeout(Duration::from_millis(300), async {
        while let Some(event) = rx1.recv().await {
            if matches!(event, NormalizedAgentEvent::WakeRequested { .. }) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(
        !woke,
        "the new user execution must not be claimed as a provider wake"
    );
    assert!(
        !server
            .state
            .requests
            .lock()
            .await
            .iter()
            .any(|request| request.path.ends_with("/interrupt")),
        "no interrupt should be posted for the new user turn"
    );

    server.send(child_frame(
        "session.text.delta",
        json!({
            "sessionID": "session-1",
            "assistantMessageID": "msg-second",
            "ordinal": 0,
            "delta": "second turn answer",
        }),
    ));
    server.send(parent_execution_succeeded());
    let second = collect_to_completion(&mut rx2).await;
    assert!(
        second.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "second turn answer"
        )),
        "the new turn should stream its own answer: {second:?}"
    );
    assert!(
        !second
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "the new turn must not fail: {second:?}"
    );
    adapter.cancel(&handle2).await.expect("cancel second turn");
    adapter.cancel(&handle1).await.expect("cancel first turn");
}

// Even after the last job ended, a new user turn inside the wake grace is not a provider wake.
#[tokio::test]
async fn new_user_turn_during_wake_grace_is_not_a_provider_wake() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx1, mut rx1) = mpsc::channel(64);
    let mut first_ctx = ctx(dir.path(), None);
    first_ctx.turn_id = "turn-1".to_owned();
    let handle1 = adapter
        .start_turn(first_ctx, tx1)
        .await
        .expect("start first turn");
    let _ = collect_to_completion(&mut rx1).await;
    server.send(parent_job("job-1", "completed"));
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx1.recv().await {
            if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                && update.status == BackgroundTaskStatus::Completed
            {
                return;
            }
        }
        panic!("the job completion update should arrive");
    })
    .await
    .expect("job completion arrived");

    *server.state.script.lock().await = Vec::new();
    let (tx2, mut rx2) = mpsc::channel(64);
    let mut second_ctx = ctx(dir.path(), Some("session-1"));
    second_ctx.turn_id = "turn-2".to_owned();
    let handle2 = adapter
        .start_turn(second_ctx, tx2)
        .await
        .expect("start second turn");
    wait_started(&mut rx2).await;
    server.send(parent_execution_started());
    let woke = tokio::time::timeout(Duration::from_millis(300), async {
        while let Some(event) = rx1.recv().await {
            if matches!(event, NormalizedAgentEvent::WakeRequested { .. }) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(
        !woke,
        "a user execution during the wake grace must not request a wake turn"
    );
    assert!(
        !server
            .state
            .requests
            .lock()
            .await
            .iter()
            .any(|request| request.path.ends_with("/interrupt")),
        "no interrupt should be posted for the new user turn"
    );
    server.send(child_frame(
        "session.text.delta",
        json!({
            "sessionID": "session-1",
            "assistantMessageID": "msg-second",
            "ordinal": 0,
            "delta": "grace turn answer",
        }),
    ));
    server.send(parent_execution_succeeded());
    let second = collect_to_completion(&mut rx2).await;
    assert!(
        second.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "grace turn answer"
        )),
        "the new turn should complete normally: {second:?}"
    );
    adapter.cancel(&handle2).await.expect("cancel second turn");
    adapter.cancel(&handle1).await.expect("cancel first turn");
}

// Cancelling a pending wake after another user turn became active must not interrupt that turn.
#[tokio::test]
async fn cancel_wake_leaves_a_new_active_turn_running() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx1, mut rx1) = mpsc::channel(64);
    let mut first_ctx = ctx(dir.path(), None);
    first_ctx.turn_id = "turn-1".to_owned();
    let handle1 = adapter
        .start_turn(first_ctx, tx1)
        .await
        .expect("start first turn");
    let _ = collect_to_completion(&mut rx1).await;
    server.send(parent_job("job-1", "completed"));
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(event) = rx1.recv().await {
            if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                && update.status == BackgroundTaskStatus::Completed
            {
                return;
            }
        }
        panic!("the job completion update should arrive");
    })
    .await
    .expect("job completion arrived");
    server.send(parent_execution_started());
    let wake_key = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx1.recv().await {
                Some(NormalizedAgentEvent::WakeRequested { wake_key, .. }) => return wake_key,
                Some(_) => {}
                None => panic!("the source sender closed before WakeRequested"),
            }
        }
    })
    .await
    .expect("provider wake should be requested before a new user turn starts");

    *server.state.script.lock().await = Vec::new();
    let (tx2, mut rx2) = mpsc::channel(64);
    let mut second_ctx = ctx(dir.path(), Some("session-1"));
    second_ctx.turn_id = "turn-2".to_owned();
    let handle2 = adapter
        .start_turn(second_ctx, tx2)
        .await
        .expect("start second turn");
    wait_started(&mut rx2).await;
    adapter
        .cancel_wake(&wake_key)
        .await
        .expect("cancel the pending wake");
    assert!(
        !server
            .state
            .requests
            .lock()
            .await
            .iter()
            .any(|request| request.path.ends_with("/interrupt")),
        "cancelling a wake must not interrupt the active user turn"
    );
    server.send(child_frame(
        "session.text.delta",
        json!({
            "sessionID": "session-1",
            "assistantMessageID": "msg-second",
            "ordinal": 0,
            "delta": "active turn answer",
        }),
    ));
    server.send(parent_execution_succeeded());
    let second = collect_to_completion(&mut rx2).await;
    assert!(
        second.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "active turn answer"
        )),
        "the active user turn should stay unaffected: {second:?}"
    );
    assert!(
        !second
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "the active user turn must not fail: {second:?}"
    );
    adapter.cancel(&handle2).await.expect("cancel second turn");
    adapter.cancel(&handle1).await.expect("cancel first turn");
}

// A failed graceful cancel on a managed server with no live turn force-kills the managed process
// and reports success so the task is marked cancelled.
#[cfg(unix)]
#[tokio::test]
async fn failed_cancel_kills_managed_server_without_live_turns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    server
        .fail_job_cancel(StatusCode::INTERNAL_SERVER_ERROR)
        .await;
    let marker = dir.path().join("cancel-killed.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-cancel.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new().with_executable(executable);
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start managed job turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "managed turn should complete: {events:?}"
    );

    adapter
        .cancel_background_task(&handle, "job-1")
        .await
        .expect("managed kill fallback should mark the cancel successful");
    wait_for_marker(&marker).await;
    let requests = server.state.requests.lock().await;
    assert!(
        requests
            .iter()
            .any(|entry| entry.path == "/api/experimental/job/job-1/cancel"),
        "the graceful cancel must have been attempted: {requests:?}"
    );
}

// The idle reaper must leave a managed server alive while its adapter job registry still tracks a
// live background job, then reap it once the job ends.
#[cfg(unix)]
#[tokio::test]
async fn reaper_keeps_managed_server_alive_for_live_background_job() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "reap-pass",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("job-reap.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-job-reap.sh",
        "reap-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start managed job-reap turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "managed turn should complete: {events:?}"
    );

    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !marker.exists(),
        "the reaper killed a managed server with a live background job: {} appeared",
        marker.display()
    );

    server.send(parent_job("job-1", "completed"));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event)
                    if background_job_updates(std::slice::from_ref(&event))
                        .last()
                        .is_some_and(|update| update.status == BackgroundTaskStatus::Completed) =>
                {
                    break;
                }
                Some(_) => {}
                None => panic!("sender closed before job completion update"),
            }
        }
    })
    .await
    .expect("the job completion update should be observed");
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

// A failed OpenCode turn must keep its detached job watcher alive for live background jobs and
// clear the reaper block once the job reports terminal.
#[cfg(unix)]
#[tokio::test]
async fn failed_turn_keeps_detached_job_watcher_and_unblocks_reaper() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![
            parent_job("job-1", "running"),
            json!({"type":"session.execution.failed","data":{"sessionID":"session-1","error":{"type":"provider_error","message":"boom"}}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("failed-job-reap.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-failed-job.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start failed-job turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "turn should fail: {events:?}"
    );
    assert_eq!(
        background_job_updates(&events).last().map(|u| u.status),
        Some(BackgroundTaskStatus::Running),
        "running job update must precede the failure: {events:?}"
    );

    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("sender closed before the failed turn's late job update"),
            }
        }
    })
    .await
    .expect("the failed turn's detached watcher should deliver the job terminal update");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);

    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

// A watchdog-failed turn with a live job must keep watching that job and release the reaper once
// the job ends.
#[cfg(unix)]
#[tokio::test]
async fn watchdog_failure_keeps_live_job_tracked_and_later_converges() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![parent_job("job-1", "running")],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("watchdog-job-reap.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-watchdog-job.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50))
        .with_watchdog_timeouts(
            Duration::from_millis(60),
            Duration::from_millis(60),
            Duration::from_millis(60),
        );
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start watchdog-job turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "watchdog should fail the turn: {events:?}"
    );
    assert_eq!(
        background_job_updates(&events).last().map(|u| u.status),
        Some(BackgroundTaskStatus::Running),
        "the job is still live at failure: {events:?}"
    );

    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("sender closed before the watchdog-failed turn's job update"),
            }
        }
    })
    .await
    .expect("the watchdog-failed turn should still watch its live job");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);

    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

// When the SSE stream closes during detached post-turn job watching, every still-live job converges
// to a Failed task update and stops blocking the reaper.
#[cfg(unix)]
#[tokio::test]
async fn stream_close_during_post_turn_watch_converges_live_jobs_to_failed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("stream-close-reap.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-stream-close.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start stream-close turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete before stream close: {events:?}"
    );
    server.send("__close__".to_owned());

    let failed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        break update;
                    }
                }
                None => panic!("sender closed before the stream-close job convergence arrived"),
            }
        }
    })
    .await
    .expect("stream close should converge the live job");
    assert_eq!(failed.job_id, "job-1");
    assert_eq!(failed.status, BackgroundTaskStatus::Failed);
    assert!(
        failed
            .output_preview
            .as_deref()
            .is_some_and(|preview| preview.contains("stream closed")),
        "stream-close convergence must explain the lost event stream: {failed:?}"
    );
    let closed_job = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::BackgroundJobStreamClosed { job_id }) => break job_id,
                Some(_) => {}
                None => panic!("sender closed before BackgroundJobStreamClosed arrived"),
            }
        }
    })
    .await
    .expect("stream close should emit BackgroundJobStreamClosed");
    assert_eq!(
        closed_job, "job-1",
        "the converged live job must emit its stream-closed event"
    );

    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

// The forced server kill must refuse when another live job shares the managed server, keeping the
// sibling tracked and cancellable.
#[cfg(unix)]
#[tokio::test]
async fn failed_cancel_refuses_to_kill_server_with_sibling_live_job() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![
            parent_job("job-1", "running"),
            parent_job("job-2", "running"),
            parent_execution_succeeded(),
        ],
        "recovered final",
    )
    .await;
    server
        .fail_job_cancel(StatusCode::INTERNAL_SERVER_ERROR)
        .await;
    let marker = dir.path().join("sibling-kill.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-sibling.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new().with_executable(executable);
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start sibling-job turn");
    let events = collect_to_completion(&mut rx).await;
    assert_eq!(
        background_job_updates(&events).len(),
        2,
        "both jobs should be tracked running: {events:?}"
    );

    adapter
        .cancel_background_task(&handle, "job-1")
        .await
        .expect_err("kill fallback must refuse while a sibling live job shares the server");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !marker.exists(),
        "the shared managed server was killed despite a sibling live job: {} appeared",
        marker.display()
    );

    // The sibling stays cancellable through the graceful path.
    *server.state.job_cancel_failure.lock().await = None;
    adapter
        .cancel_background_task(&handle, "job-2")
        .await
        .expect("the sibling job must remain cancellable");
    let requests = server.state.requests.lock().await;
    assert!(
        requests
            .iter()
            .any(|entry| entry.path == "/api/experimental/job/job-2/cancel"),
        "sibling cancel was not posted: {requests:?}"
    );
    drop(requests);

    // Once the target is the sole live job, the forced kill fallback is allowed again.
    server
        .fail_job_cancel(StatusCode::INTERNAL_SERVER_ERROR)
        .await;
    adapter
        .cancel_background_task(&handle, "job-1")
        .await
        .expect("sole live job should force-kill the managed server");
    wait_for_marker(&marker).await;
}

// Closing a session clears all its job registry entries, including live ones, so the idle reaper is
// no longer blocked by an unobserved watcher.
#[cfg(unix)]
#[tokio::test]
async fn close_session_clears_live_jobs_and_unblocks_reaper() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![parent_job("job-1", "running"), parent_execution_succeeded()],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("close-session-reap.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-close-job.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start close-session job turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete with live job: {events:?}"
    );
    let session_id = handle
        .provider_session_id
        .clone()
        .expect("turn started with a session id");

    adapter
        .close_session(&session_id)
        .await
        .expect("close session with live job");
    assert!(
        server
            .state
            .requests
            .lock()
            .await
            .iter()
            .any(|entry| entry.path == "/api/experimental/job/job-1/cancel"),
        "closing a session must cancel its live provider jobs"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

// Cancelling a turn with a tracked live job clears that turn's registry entries so the reaper is
// no longer blocked.
#[cfg(unix)]
#[tokio::test]
async fn cancel_turn_clears_live_job_registry_and_unblocks_reaper() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("managed-pass", Vec::new(), "recovered final").await;
    let marker = dir.path().join("cancel-turn-reap.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-cancel-turn.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start active job turn");
    server.send(parent_job("job-1", "running"));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event)
                    if background_job_updates(std::slice::from_ref(&event))
                        .last()
                        .is_some_and(|update| update.status == BackgroundTaskStatus::Running) =>
                {
                    break;
                }
                Some(_) => {}
                None => panic!("sender closed before the running job update"),
            }
        }
    })
    .await
    .expect("active turn should track the running job");

    adapter
        .cancel(&handle)
        .await
        .expect("cancel active turn with live job");
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter.reap_idle_processes().await;
    wait_for_marker(&marker).await;
}

// A cancelled turn's cleared job entry must not act as a stale sibling blocking a later managed
// kill fallback for a new live job.
#[cfg(unix)]
#[tokio::test]
async fn cancel_turn_clears_stale_job_before_later_kill_fallback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("managed-pass", Vec::new(), "recovered final").await;
    let marker = dir.path().join("cancel-stale-kill.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-stale-job.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new().with_executable(executable);
    let (tx1, mut rx1) = mpsc::channel(64);
    let handle1 = adapter
        .start_turn(ctx(dir.path(), None), tx1)
        .await
        .expect("start first active job turn");
    server.send(parent_job("job-1", "running"));
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx1.recv().await {
                Some(event)
                    if background_job_updates(std::slice::from_ref(&event))
                        .last()
                        .is_some_and(|update| update.status == BackgroundTaskStatus::Running) =>
                {
                    break;
                }
                Some(_) => {}
                None => panic!("sender closed before the first running job update"),
            }
        }
    })
    .await
    .expect("first turn should track its running job");
    adapter.cancel(&handle1).await.expect("cancel first turn");

    *server.state.script.lock().await =
        vec![parent_job("job-2", "running"), parent_execution_succeeded()];
    let mut second_ctx = ctx(dir.path(), None);
    second_ctx.turn_id = "turn-second".to_owned();
    let (tx2, mut rx2) = mpsc::channel(64);
    let handle2 = adapter
        .start_turn(second_ctx, tx2)
        .await
        .expect("start second job turn");
    let events = collect_to_completion(&mut rx2).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "second turn should complete: {events:?}"
    );

    server
        .fail_job_cancel(StatusCode::INTERNAL_SERVER_ERROR)
        .await;
    adapter
        .cancel_background_task(&handle2, "job-2")
        .await
        .expect("stale cancelled-turn job must not block kill fallback");
    wait_for_marker(&marker).await;
}

// A failed graceful cancel must not kill the managed server when the target job is already terminal
// or absent from the live registry.
#[cfg(unix)]
#[tokio::test]
async fn failed_cancel_does_not_kill_server_for_terminal_or_absent_target() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![
            parent_job("job-1", "running"),
            parent_job("job-1", "completed"),
            parent_execution_succeeded(),
        ],
        "recovered final",
    )
    .await;
    let marker = dir.path().join("terminal-target-kill.marker");
    let executable = write_fake_managed_script(
        dir.path(),
        "fake-opencode-terminal-target.sh",
        "managed-pass",
        &server.url,
        &marker,
        None,
    );
    let adapter = OpenCodeAdapter::new().with_executable(executable);
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start terminal-target turn");
    let events = collect_to_completion(&mut rx).await;
    assert_eq!(
        background_job_updates(&events).last().map(|u| u.status),
        Some(BackgroundTaskStatus::Completed),
        "job should be terminal before cancel: {events:?}"
    );

    server
        .fail_job_cancel(StatusCode::INTERNAL_SERVER_ERROR)
        .await;
    adapter
        .cancel_background_task(&handle, "job-1")
        .await
        .expect_err("a terminal target must not force-kill the managed server");
    adapter
        .cancel_background_task(&handle, "job-absent")
        .await
        .expect_err("an absent target must not force-kill the managed server");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !marker.exists(),
        "the managed server was killed for a non-live target: {} appeared",
        marker.display()
    );
}

// A subagent job is projected through the child-session tracker and must never become a background
// task of the parent turn.
#[tokio::test]
async fn subagent_job_status_changes_do_not_emit_task_updates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_subagent_job("job-sub", "running"),
            parent_subagent_job("job-sub", "completed"),
            parent_execution_succeeded(),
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
        .expect("start subagent-job turn");
    let events = collect_to_completion(&mut rx).await;

    assert!(
        background_job_updates(&events).is_empty(),
        "a subagent job is not a parent background task: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the subagent job frames must not disturb turn completion: {events:?}"
    );
}

// A successful parent task tool call says nothing about a child that is still running: it must not
// complete the child run; the run closes once, at the child's own terminal, and keeps the result
// preview the launch reported.
#[tokio::test]
async fn task_success_does_not_complete_a_running_child() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called(
                "tool-task-1",
                json!({ "prompt": "Inspect the repo", "description": "Explore the repo" }),
            ),
            child_session_created(),
            child_frame(
                "session.tool.success",
                json!({
                    "sessionID": "session-1",
                    "id": "tool-task-1",
                    "content": [{"type": "text", "text": "child finished"}],
                    "executed": true,
                }),
            ),
            child_text("still working"),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start task-success turn");
    let events = collect_to_completion(&mut rx).await;

    let still_working_index = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::SubagentItem { subagent_id, text, .. }
                    if subagent_id == "session-child" && text == "still working"
            )
        })
        .unwrap_or_else(|| panic!("the running child item was lost: {events:?}"));
    let completions: Vec<(usize, SubagentStatus, Option<String>)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                ..
            } if subagent_id == "session-child" => Some((index, *status, result_preview.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        completions.len(),
        1,
        "the child must complete exactly once: {events:?}"
    );
    assert_eq!(completions[0].1, SubagentStatus::Completed);
    assert!(
        completions[0].0 > still_working_index,
        "the task tool success completed a running child: {events:?}"
    );
    assert!(
        completions[0]
            .2
            .as_deref()
            .is_some_and(|preview| preview.contains("child finished")),
        "the deferred run keeps the task result preview: {events:?}"
    );
}

// A background subagent tool returns while its child keeps running, so the child's own terminal
// must close the run while the parent turn is still live.
#[tokio::test]
async fn background_subagent_terminal_completes_the_run_before_the_parent_continues() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-bg-1", "subagent"),
            parent_tool_called(
                "call-bg-1",
                json!({ "prompt": "Inspect the repo", "description": "Explore the repo" }),
            ),
            child_session_created(),
            background_subagent_succeeded("call-bg-1", "session-child"),
            child_text("background answer"),
            child_execution_succeeded(),
            child_frame(
                "session.text.delta",
                json!({ "sessionID": "session-1", "delta": "parent continued" }),
            ),
            parent_execution_succeeded(),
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
        .expect("start background turn");
    let events = collect_to_completion(&mut rx).await;

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                parent_tool_call_id,
                ..
            } => Some(parent_tool_call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "one launch starts one child: {events:?}");
    assert_eq!(
        started[0].as_deref(),
        Some("call-bg-1"),
        "the background subagent launch links its child run"
    );

    let parent_continued = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::TextDelta { text, .. } if text == "parent continued"
            )
        })
        .unwrap_or_else(|| panic!("the parent continuation was lost: {events:?}"));
    let completions: Vec<(usize, SubagentStatus, Option<String>)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                ..
            } if subagent_id == "session-child" => Some((index, *status, result_preview.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        completions.len(),
        1,
        "the child must reach exactly one terminal state: {events:?}"
    );
    assert_eq!(completions[0].1, SubagentStatus::Completed);
    assert!(
        !completions[0]
            .2
            .as_deref()
            .is_some_and(|preview| preview.contains("working in the background")),
        "the launch acknowledgement must not become the result preview: {events:?}"
    );
    assert!(
        completions[0].0 < parent_continued,
        "the run must close at the child's own terminal, not with the turn: {events:?}"
    );
}

// A follow-up launch reuses an idle child session; the completed run reopens for the new round and
// keeps streaming its ordered items.
#[tokio::test]
async fn follow_up_round_reopens_the_completed_child_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-bg-1", "subagent"),
            parent_tool_called(
                "call-bg-1",
                json!({ "prompt": "Inspect the repo", "description": "Explore the repo" }),
            ),
            child_session_created(),
            background_subagent_succeeded("call-bg-1", "session-child"),
            child_text("round one"),
            child_execution_succeeded(),
            parent_tool_started("call-bg-2", "subagent"),
            parent_tool_called(
                "call-bg-2",
                json!({
                    "sessionID": "session-child",
                    "prompt": "Round two",
                    "description": "More work",
                }),
            ),
            background_subagent_succeeded("call-bg-2", "session-child"),
            child_execution_started(),
            child_text("round two"),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start follow-up turn");
    let events = collect_to_completion(&mut rx).await;

    let starts: Vec<usize> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            NormalizedAgentEvent::SubagentStarted { subagent_id, .. }
                if subagent_id == "session-child" =>
            {
                Some(index)
            }
            _ => None,
        })
        .collect();
    let completions: Vec<(usize, SubagentStatus)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                ..
            } if subagent_id == "session-child" => Some((index, *status)),
            _ => None,
        })
        .collect();
    assert_eq!(
        starts.len(),
        2,
        "the follow-up starts a new round: {events:?}"
    );
    let started_calls: Vec<Option<String>> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                ..
            } if subagent_id == "session-child" => Some(parent_tool_call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        started_calls,
        vec![Some("call-bg-1".to_owned()), Some("call-bg-2".to_owned())],
        "each round reports its own launching tool call: {events:?}"
    );
    assert_eq!(
        completions.len(),
        2,
        "each round reports its own terminal: {events:?}"
    );
    assert!(starts[0] < completions[0].0 && completions[0].0 < starts[1]);
    assert!(starts[1] < completions[1].0);
    let turn_complete = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .expect("turn completes");
    assert!(
        completions[1].0 < turn_complete,
        "the follow-up ack that arrives before execution.started must close round two before the turn ends: {events:?}"
    );
    assert!(
        completions
            .iter()
            .all(|(_, status)| *status == SubagentStatus::Completed),
        "both rounds succeeded: {events:?}"
    );

    let texts: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentItem { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.contains(&"round one") && texts.contains(&"round two"),
        "both rounds keep their items: {texts:?}"
    );
}

// A follow-up call names an existing child and must not consume the launch slot of the next child.
#[tokio::test]
async fn follow_up_launch_does_not_pair_the_next_child_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-follow", "subagent"),
            parent_tool_called(
                "call-follow",
                json!({
                    "sessionID": "session-existing",
                    "prompt": "More work",
                    "description": "More work",
                }),
            ),
            parent_tool_started("call-new", "subagent"),
            parent_tool_called(
                "call-new",
                json!({ "prompt": "Inspect the repo", "description": "Explore the repo" }),
            ),
            child_session_created(),
            background_subagent_succeeded("call-new", "session-child"),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start paired turn");
    let events = collect_to_completion(&mut rx).await;

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                parent_tool_call_id,
                ..
            } => Some(parent_tool_call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        started.len(),
        1,
        "one child session is announced: {events:?}"
    );
    assert_eq!(
        started[0].as_deref(),
        Some("call-new"),
        "the follow-up call must not take the new child's launch slot: {events:?}"
    );
}

// When the last live child ends while the parent is idle and no wake frame follows, the wake grace
// still completes the turn exactly once.
#[tokio::test]
async fn idle_parent_completes_after_the_wake_grace_when_no_wake_arrives() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            child_session_created(),
            parent_execution_succeeded(),
            child_text("last child item"),
            child_execution_succeeded(),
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
        .expect("start grace turn");

    let started = Instant::now();
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let Some(event) = rx.recv().await else {
                panic!("the event stream closed before the wake grace completed the turn");
            };
            let terminal = matches!(
                event,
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
    .expect("the wake grace should complete the turn");

    assert!(
        started.elapsed() >= Duration::from_secs(5),
        "the turn completed before the 5s wake grace: {:?}",
        started.elapsed()
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the grace must publish one completion: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::SubagentCompleted { subagent_id, .. }
                if subagent_id == "session-child"
        )),
        "the grace closes the child run: {events:?}"
    );

    // The reader is aborted after the grace completion, so no second terminal may follow.
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
                    | NormalizedAgentEvent::AuthRequired { .. }
            ),
            "the turn reached a second terminal event: {event:?}"
        );
    }
}

// Plan done predicate #4: a turn waiting on a live child must not hit the parent's silence budget.
#[tokio::test]
async fn live_child_silence_outlives_the_streaming_budget() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            child_session_created(),
            parent_execution_succeeded(),
            child_frame(
                "session.text.delta",
                json!({ "sessionID": "session-1", "delta": "parent idle marker" }),
            ),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_watchdog_timeouts(
            Duration::from_millis(60),
            Duration::from_millis(60),
            Duration::from_millis(60),
        );
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start live-child watchdog turn");
    let mut before = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(event @ NormalizedAgentEvent::SubagentStarted { .. }) => {
                    before.push(event);
                    break;
                }
                Some(event) => before.push(event),
                None => panic!("event stream closed before the child started"),
            }
        }
    })
    .await
    .expect("the child session should announce its run");
    // The marker text follows the parent success on the same channel, so seeing it proves the
    // parent-idle state is installed before the silence window starts.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TextDelta { text, .. })
                    if text == "parent idle marker" =>
                {
                    break;
                }
                Some(event) => before.push(event),
                None => panic!("event stream closed before the parent idle marker"),
            }
        }
    })
    .await
    .expect("the parent idle marker should arrive");
    let started_wait = before
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::WaitStarted {
                wait_id,
                kind,
                summary,
                references,
                deadline_at,
            } => Some((
                wait_id.clone(),
                *kind,
                summary.clone(),
                references.clone(),
                *deadline_at,
            )),
            _ => None,
        })
        .expect("waiting on a live child must publish WaitStarted");
    assert_eq!(started_wait.1, TurnWaitKind::Subagent);
    assert_eq!(started_wait.2, "Waiting for 1 subagent(s)");
    assert_eq!(started_wait.3, vec!["session-child".to_owned()]);
    assert!(started_wait.4 > 0);

    // The parent execution already finished, so its own budget is exhausted; only the live-child
    // exemption can keep the turn open. Drain longer than the 60ms budget.
    let mut during = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(250), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    assert!(
                        !matches!(
                            event,
                            NormalizedAgentEvent::TurnCompleted { .. }
                                | NormalizedAgentEvent::TurnFailed { .. }
                                | NormalizedAgentEvent::AuthRequired { .. }
                        ),
                        "the watchdog ended a turn waiting on a live child: {event:?}"
                    );
                    during.push(event);
                }
                None => panic!("event stream closed while waiting on a live child"),
            }
        }
    })
    .await;

    server.send(child_execution_succeeded());
    server.send(parent_execution_succeeded());
    let events = collect_to_completion(&mut rx).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the turn must complete exactly once: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "the turn must not fail after the child ends: {events:?}"
    );
    assert!(
        during
            .iter()
            .all(|event| !matches!(event, NormalizedAgentEvent::WaitEnded { .. })),
        "the wait must stay live until the child ends: {during:?}"
    );
    let ended = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::WaitEnded { wait_id, outcome } => {
                Some((wait_id.clone(), *outcome))
            }
            _ => None,
        })
        .expect("the end of the wait must publish WaitEnded");
    assert_eq!(ended.0, started_wait.0);
    assert_eq!(ended.1, WaitOutcome::Completed);
}

// A wake execution started while the live child wait is active ends that wait as Woke.
#[tokio::test]
async fn live_child_wait_ends_woke_when_wake_execution_starts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![child_session_created(), parent_execution_succeeded()],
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
        .expect("start wake wait turn");

    let wait_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::WaitStarted { wait_id, kind, .. }) => {
                    assert_eq!(kind, TurnWaitKind::Subagent);
                    return wait_id;
                }
                Some(_) => {}
                None => panic!("event stream closed before WaitStarted"),
            }
        }
    })
    .await
    .expect("a live child wait must start");

    server.send(parent_execution_started());
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(event @ NormalizedAgentEvent::WaitEnded { .. }) => return event,
                Some(_) => {}
                None => panic!("event stream closed before WaitEnded"),
            }
        }
    })
    .await
    .expect("a wake execution must end the wait");
    match ended {
        NormalizedAgentEvent::WaitEnded {
            wait_id: ended_id,
            outcome,
        } => {
            assert_eq!(ended_id, wait_id);
            assert_eq!(outcome, WaitOutcome::Woke);
        }
        other => panic!("expected WaitEnded, got {other:?}"),
    }
}

// An expired live-child wait fails with its own code and still keeps the live-job watcher alive.
#[tokio::test]
async fn expired_live_child_wait_fails_with_background_wait_timeout_and_keeps_job_watcher() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            child_session_created(),
            parent_execution_succeeded(),
            parent_job("job-1", "running"),
        ],
        "recovered final",
    )
    .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned())
        .with_watchdog_timeouts(
            Duration::from_millis(60),
            Duration::from_millis(60),
            Duration::from_millis(60),
        )
        .with_background_wait_timeout(Duration::from_millis(150));
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start expired-wait turn");

    let events = collect_to_completion(&mut rx).await;
    let failed = events.iter().find_map(|event| match event {
        NormalizedAgentEvent::TurnFailed {
            error_code,
            message,
        } => Some((error_code.as_str(), message.as_str())),
        _ => None,
    });
    let (error_code, message) = failed.expect("an expired wait must fail the turn");
    assert_eq!(error_code, "background_wait_timeout", "{events:?}");
    assert!(message.contains("opencode"), "{message}");

    let started_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::WaitStarted { .. }))
        .expect("the wait must have started");
    let ended_index = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::WaitEnded {
                    outcome: WaitOutcome::Expired,
                    ..
                }
            )
        })
        .expect("the expired wait must publish WaitEnded(Expired)");
    let failed_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. }))
        .expect("failure present");
    assert!(started_index < ended_index && ended_index < failed_index);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
    );

    // A live background job survived the wait failure: its detached watcher keeps forwarding.
    server.send(parent_job("job-1", "completed"));
    let late = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(event) => {
                    if let Some(update) = background_job_updates(std::slice::from_ref(&event)).pop()
                    {
                        return update;
                    }
                }
                None => panic!("the sender closed before the late job update arrived"),
            }
        }
    })
    .await
    .expect("the live-job watcher must keep forwarding after the wait expires");
    assert_eq!(late.job_id, "job-1");
    assert_eq!(late.status, BackgroundTaskStatus::Completed);
}

// Foreign sessions share the server's event stream; their frames must not reset the turn's wake
// grace, which stays bounded by this turn's own silence.
#[tokio::test]
async fn foreign_session_frames_do_not_postpone_the_wake_grace() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            child_session_created(),
            parent_execution_succeeded(),
            child_execution_succeeded(),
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
        .expect("start foreign-traffic grace turn");

    let started = Instant::now();
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut ticker = tokio::time::interval(Duration::from_millis(800));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    server.send(child_frame(
                        "session.text.delta",
                        json!({ "sessionID": "foreign-session", "delta": "foreign noise" }),
                    ));
                }
                event = rx.recv() => {
                    let Some(event) = event else {
                        panic!("event stream closed before the wake grace completed the turn");
                    };
                    let terminal = matches!(
                        event,
                        NormalizedAgentEvent::TurnCompleted { .. }
                            | NormalizedAgentEvent::TurnFailed { .. }
                            | NormalizedAgentEvent::AuthRequired { .. }
                    );
                    events.push(event);
                    if terminal {
                        break;
                    }
                }
            }
        }
    })
    .await
    .expect("foreign session traffic must not postpone the bounded wake grace");

    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(5),
        "the turn completed before the wake grace window: {elapsed:?}"
    );
    assert!(
        elapsed <= Duration::from_secs(7),
        "foreign traffic postponed the wake grace: {elapsed:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the grace must publish one completion: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. })),
        "the turn must not fail: {events:?}"
    );
}

// U2c: a run's short text deltas are buffered per `(subagent_id, kind)` and published as one item
// once the batch boundary is reached, instead of one row per token.
#[tokio::test]
async fn twenty_short_child_reasoning_fragments_coalesce_into_one_item() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut script = vec![
        parent_tool_started("tool-task-1", "task"),
        parent_tool_called(
            "tool-task-1",
            json!({ "prompt": "Inspect the repo", "description": "Explore the repo" }),
        ),
        child_session_created(),
    ];
    let mut expected = String::new();
    for index in 0..20 {
        let fragment = format!("fragment-{index};");
        expected.push_str(&fragment);
        script.push(child_reasoning(&fragment));
    }
    script.push(child_execution_succeeded());
    script.push(child_frame(
        "session.tool.success",
        json!({
            "sessionID": "session-1",
            "id": "tool-task-1",
            "content": [{"type": "text", "text": "child finished"}],
            "executed": true,
        }),
    ));
    script.push(parent_execution_succeeded());
    let server = start_mock("secret", script, "recovered final").await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());

    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;

    let items = subagent_items(&events, "session-child");
    assert_eq!(
        items.len(),
        1,
        "20 short reasoning fragments must become exactly one item: {events:?}"
    );
    let NormalizedAgentEvent::SubagentItem { kind, text, .. } = &items[0] else {
        panic!("expected one subagent item: {items:?}");
    };
    assert_eq!(*kind, SubagentItemKind::Reasoning);
    assert_eq!(
        text, &expected,
        "the coalesced text must keep every fragment in order"
    );
    let completed = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::SubagentCompleted { .. }))
        .expect("the child reports its terminal");
    let item = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::SubagentItem { .. }))
        .expect("the child item reached the stream");
    assert!(
        item < completed,
        "the coalesced item must precede the child terminal: {events:?}"
    );
}

// U2c: the byte budget publishes a batch immediately, without waiting for the window or a boundary.
#[tokio::test]
async fn a_full_kilobyte_child_text_batch_is_published_immediately() {
    let dir = tempfile::tempdir().expect("tempdir");
    let big = "a".repeat(1024);
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called("tool-task-1", json!({ "prompt": "Inspect" })),
            child_session_created(),
            child_reasoning(&big),
            child_reasoning("tail"),
            child_execution_succeeded(),
            child_frame(
                "session.tool.success",
                json!({ "sessionID": "session-1", "id": "tool-task-1", "executed": true }),
            ),
            parent_execution_succeeded(),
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
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;

    let texts: Vec<String> = subagent_items(&events, "session-child")
        .into_iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentItem { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts.len(),
        2,
        "the 1 KiB batch must be published before the remaining delta: {events:?}"
    );
    assert_eq!(
        texts[0].len(),
        1024,
        "the first batch is exactly the budget"
    );
    assert_eq!(
        texts[1], "tail",
        "the remainder waits for the next boundary"
    );
}

// U2c: a tool item is its own evidence row, so the buffered text is published ahead of it.
#[tokio::test]
async fn a_child_tool_item_flushes_buffered_text_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called("tool-task-1", json!({ "prompt": "Inspect" })),
            child_session_created(),
            child_reasoning("thinking"),
            child_tool_started("child-tool-1", "shell"),
            child_execution_succeeded(),
            child_frame(
                "session.tool.success",
                json!({ "sessionID": "session-1", "id": "tool-task-1", "executed": true }),
            ),
            parent_execution_succeeded(),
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
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;

    let items = subagent_items(&events, "session-child");
    let kinds: Vec<SubagentItemKind> = items
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentItem { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        vec![SubagentItemKind::Reasoning, SubagentItemKind::Tool],
        "buffered reasoning must precede the tool item: {events:?}"
    );
    match &items[0] {
        NormalizedAgentEvent::SubagentItem { text, .. } => assert_eq!(text, "thinking"),
        _ => panic!("expected the reasoning item first: {items:?}"),
    }
}

// U2c: a closed stream still delivers whatever the window buffered, before the turn completes.
#[tokio::test]
async fn a_closed_stream_flushes_buffered_child_text_before_completion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called("tool-task-1", json!({ "prompt": "Inspect" })),
            child_session_created(),
            child_reasoning("buffered child work"),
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
        .expect("start attached turn");
    let events = collect_to_completion(&mut rx).await;

    let item = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::SubagentItem { subagent_id, text, .. }
                    if subagent_id == "session-child" && text == "buffered child work"
            )
        })
        .unwrap_or_else(|| panic!("the buffered child text was lost: {events:?}"));
    let completion = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .expect("the turn completed after reconciliation");
    assert!(
        item < completion,
        "the buffered item must precede the completion: {events:?}"
    );
}

// U2c: a silent stream publishes the buffered batch when its 50 ms window closes.
#[tokio::test]
async fn an_idle_stream_publishes_the_buffered_child_text_at_the_window_deadline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("tool-task-1", "task"),
            parent_tool_called("tool-task-1", json!({ "prompt": "Inspect" })),
            child_session_created(),
            child_reasoning("windowed child text"),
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
        .expect("start attached turn");
    let text = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::SubagentItem {
                    subagent_id, text, ..
                }) if subagent_id == "session-child" => return text,
                Some(_) => {}
                None => panic!("the event stream closed before the buffered text was published"),
            }
        }
    })
    .await
    .expect("the 50 ms window must publish the buffered text on a silent stream");
    assert_eq!(text, "windowed child text");
    adapter.cancel(&handle).await.expect("cancel the turn");
}

/// Writes the user's OpenCode config under `home` and returns the home directory.
fn opencode_home_with_local_and_remote_servers() -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("tempdir");
    let config_dir = home.path().join(".config/opencode");
    std::fs::create_dir_all(&config_dir).expect("create config dir");
    std::fs::write(
        config_dir.join("opencode.json"),
        json!({
            "mcp": {
                "servers": {
                    "local-tool": { "type": "local", "command": ["npx", "-y", "some-mcp"] },
                    "remote-tool": { "type": "remote", "url": "https://mcp.example.test/mcp" },
                }
            }
        })
        .to_string(),
    )
    .expect("write user config");
    home
}

/// Writes a fake `opencode serve` that records `OPENCODE_CONFIG_CONTENT` into `out` before it
/// announces `url`, then stays alive until it is terminated.
#[cfg(unix)]
fn write_env_recording_managed_script(dir: &Path, name: &str, url: &str, out: &Path) -> PathBuf {
    let executable = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
trap 'exit 0' TERM INT
printf '%s' "$OPENCODE_CONFIG_CONTENT" > "{out}"
printf 'server listening on {url}\n'
printf 'server password managed-pass\n'
while :; do sleep 1; done
"#,
        out = out.display(),
        url = url,
    );
    std::fs::write(&executable, script).expect("write env recording executable");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
        .expect("make env recording executable runnable");
    executable
}

// U2d: the managed server receives the MCP policy as an inline config document, while the user's
// config file is left untouched.
#[cfg(unix)]
#[tokio::test]
async fn managed_server_receives_the_configured_mcp_policy() {
    const CONFIG_CONTENT: &str = "OPENCODE_CONFIG_CONTENT";
    let home = opencode_home_with_local_and_remote_servers();
    let user_config = home.path().join(".config/opencode/opencode.json");
    let before = std::fs::read_to_string(&user_config).expect("read user config");

    for (name, policy) in [
        ("remote_only", OpenCodeMcpPolicy::RemoteOnly),
        ("off", OpenCodeMcpPolicy::Off),
        ("inherit", OpenCodeMcpPolicy::Inherit),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = start_mock("managed-pass", succeeded_script(), "recovered final").await;
        let out = dir.path().join(format!("{name}.env"));
        let executable = write_env_recording_managed_script(
            dir.path(),
            &format!("fake-opencode-{name}.sh"),
            &server.url,
            &out,
        );
        let adapter = OpenCodeAdapter::new()
            .with_executable(executable)
            .with_extension_home(home.path())
            .with_mcp_policy(policy);
        let mut turn = ctx(dir.path(), None);
        // Keep the inherited environment deterministic: the child sees exactly this value.
        turn.env = vec![(CONFIG_CONTENT.to_owned(), String::new())];
        let (tx, mut rx) = mpsc::channel(64);
        adapter
            .start_turn(turn, tx)
            .await
            .expect("start managed turn");
        let _ = collect_to_completion(&mut rx).await;

        let recorded = std::fs::read_to_string(&out).expect("the fake server recorded its env");
        let document: Value = serde_json::from_str(&recorded)
            .unwrap_or_else(|error| panic!("{name} content is not JSON: {error}: {recorded}"));
        assert_eq!(
            document.pointer("/experimental/todo"),
            Some(&json!(true)),
            "`{name}` must enable the todowrite tool: {recorded}"
        );
        assert!(
            document.pointer("/experimental/hook").is_none(),
            "`{name}` must not inject provider hook interception configuration: {recorded}"
        );
        match policy {
            OpenCodeMcpPolicy::Inherit => assert!(
                document.get("mcp").is_none(),
                "`inherit` must not add or disable any MCP server: {recorded}"
            ),
            OpenCodeMcpPolicy::RemoteOnly | OpenCodeMcpPolicy::Off => {
                let servers = &document["mcp"]["servers"];
                assert_eq!(
                    servers["local-tool"]["disabled"],
                    json!(true),
                    "`{name}` disables the local command server: {recorded}"
                );
                let remote_disabled = servers
                    .get("remote-tool")
                    .and_then(|server| server.get("disabled"))
                    == Some(&json!(true));
                assert_eq!(
                    remote_disabled,
                    policy == OpenCodeMcpPolicy::Off,
                    "`{name}` only disables the remote server when the policy is `off`: {recorded}"
                );
            }
        }
        drop(adapter);
    }

    // Without a discovered extension home there is no user config to merge, but the managed server
    // still receives the document carrying the todo flag.
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = start_mock("managed-pass", succeeded_script(), "recovered final").await;
        let out = dir.path().join("no-home.env");
        let executable = write_env_recording_managed_script(
            dir.path(),
            "fake-opencode-no-home.sh",
            &server.url,
            &out,
        );
        let adapter = OpenCodeAdapter::new()
            .with_executable(executable)
            .with_mcp_policy(OpenCodeMcpPolicy::Inherit);
        let mut turn = ctx(dir.path(), None);
        turn.env = vec![(CONFIG_CONTENT.to_owned(), String::new())];
        let (tx, mut rx) = mpsc::channel(64);
        adapter
            .start_turn(turn, tx)
            .await
            .expect("start managed turn without extension home");
        let _ = collect_to_completion(&mut rx).await;

        let recorded = std::fs::read_to_string(&out).expect("the fake server recorded its env");
        let document: Value = serde_json::from_str(&recorded)
            .unwrap_or_else(|error| panic!("no-home content is not JSON: {error}: {recorded}"));
        assert_eq!(
            document.pointer("/experimental/todo"),
            Some(&json!(true)),
            "a managed server without an extension home still enables todowrite: {recorded}"
        );
        assert!(
            document.pointer("/experimental/hook").is_none(),
            "a managed server without an extension home injects no provider hook config: {recorded}"
        );
        drop(adapter);
    }

    assert_eq!(
        std::fs::read_to_string(&user_config).expect("read user config again"),
        before,
        "the user's config file must never be modified"
    );
}

#[tokio::test]
async fn session_instructions_append_to_plain_prompt_on_a_fresh_session_only() {
    for (session, instructions, expected_text) in [
        (None, None, "hello"),
        (
            None,
            Some("Use the native steps tool."),
            "hello\n\nUse the native steps tool.",
        ),
        (
            Some("session-1"),
            Some("Use the native steps tool."),
            "hello",
        ),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let server = start_mock(
            "secret",
            vec![
                json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}})
                    .to_string(),
            ],
            "recovered final",
        )
        .await;
        let adapter = OpenCodeAdapter::new()
            .with_server_url(server.url.clone())
            .with_password("secret".to_owned());
        let mut turn_ctx = ctx(dir.path(), session);
        turn_ctx.session_instructions = instructions.map(str::to_owned);
        let (tx, mut rx) = mpsc::channel(64);
        adapter
            .start_turn(turn_ctx, tx)
            .await
            .expect("start instructions turn");
        let _ = collect_to_completion(&mut rx).await;

        let requests = server.state.requests.lock().await;
        let prompt = requests
            .iter()
            .find(|request| request.path.ends_with("/prompt"))
            .expect("prompt request recorded");
        let body: Value = serde_json::from_str(&prompt.body).expect("prompt body json");
        assert_eq!(body["text"], json!(expected_text));
        assert!(
            body.get("system").is_none(),
            "OpenCode prompt has no system field"
        );
    }
}

// Real OpenCode v2 ordering: the tool result names its child in `metadata.sessionID` before the
// child session announcement arrives. The result is remembered and binds the child on creation.
#[tokio::test]
async fn metadata_session_id_binds_child_when_tool_success_precedes_session_created() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-early", "subagent"),
            parent_tool_called(
                "call-early",
                json!({ "prompt": "Inspect early", "description": "Early child" }),
            ),
            background_subagent_succeeded("call-early", "session-child"),
            child_session_created(),
            child_text("early work"),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start early-result turn");
    let events = collect_to_completion(&mut rx).await;

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                ..
            } if subagent_id == "session-child" => Some(parent_tool_call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "one child starts: {events:?}");
    assert_eq!(
        started[0].as_deref(),
        Some("call-early"),
        "a tool result that arrives first must still bind its child: {events:?}"
    );
    let completed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                ..
            } if subagent_id == "session-child" => Some(*status),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed,
        vec![SubagentStatus::Completed],
        "the child closes at its own terminal: {events:?}"
    );
}

// The ordinary ordering: the child session exists first and the `metadata.sessionID` result
// arrives after it; the explicit identity still names the same linked run.
#[tokio::test]
async fn metadata_session_id_binds_child_when_tool_success_follows_session_created() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-late", "subagent"),
            parent_tool_called(
                "call-late",
                json!({ "prompt": "Inspect late", "description": "Late child" }),
            ),
            child_session_created(),
            child_text("late work"),
            background_subagent_succeeded("call-late", "session-child"),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start late-result turn");
    let events = collect_to_completion(&mut rx).await;

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                parent_tool_call_id,
                title,
                prompt,
                ..
            } => Some((parent_tool_call_id.clone(), title.clone(), prompt.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "one child starts: {events:?}");
    assert_eq!(started[0].0.as_deref(), Some("call-late"));
    assert_eq!(started[0].1, "Explore the repo");
    assert_eq!(started[0].2, "Inspect late");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                NormalizedAgentEvent::SubagentCompleted { status, .. }
                    if *status == SubagentStatus::Completed
            ))
            .count(),
        1,
        "the child completes exactly once: {events:?}"
    );
}

// Frames of another parent session on the shared event stream never enter this turn's tool
// bookkeeping or launch pairing, and they do not starve the turn's own heartbeat/completion.
#[tokio::test]
async fn foreign_session_tool_frames_do_not_pollute_launch_pairing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            child_frame(
                "session.tool.input.started",
                json!({ "sessionID": "session-2", "id": "foreign-call", "name": "subagent" }),
            ),
            child_frame(
                "session.tool.called",
                json!({
                    "sessionID": "session-2",
                    "id": "foreign-call",
                    "input": { "prompt": "Foreign", "description": "Foreign child" },
                }),
            ),
            child_frame(
                "session.tool.success",
                json!({
                    "sessionID": "session-2",
                    "id": "foreign-call",
                    "content": [{"type": "text", "text": "foreign result"}],
                    "metadata": { "sessionID": "session-foreign", "status": "running", "truncated": false },
                    "executed": true,
                }),
            ),
            parent_tool_started("call-own", "subagent"),
            parent_tool_called(
                "call-own",
                json!({ "prompt": "Own work", "description": "Own child" }),
            ),
            child_session_created(),
            background_subagent_succeeded("call-own", "session-child"),
            child_text("own work"),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start foreign-frame turn");
    let events = collect_to_completion(&mut rx).await;

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                title,
                prompt,
                ..
            } => Some((
                subagent_id.clone(),
                parent_tool_call_id.clone(),
                title.clone(),
                prompt.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 1, "only the own child starts: {events:?}");
    assert_eq!(started[0].0, "session-child");
    assert_eq!(
        started[0].1.as_deref(),
        Some("call-own"),
        "a foreign launch must not consume the own launch slot: {events:?}"
    );
    assert_eq!(started[0].2, "Explore the repo");
    assert_eq!(started[0].3, "Own work");
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the turn still completes despite foreign frames on the stream: {events:?}"
    );
}

// A background launch whose acknowledgement arrives only after the child's terminal still closes
// promptly from the late acknowledgement.
#[tokio::test]
async fn late_background_ack_closes_an_already_ended_child() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-bg-late", "subagent"),
            parent_tool_called(
                "call-bg-late",
                json!({ "prompt": "Inspect", "description": "Background child" }),
            ),
            child_session_created(),
            child_text("background answer"),
            child_execution_succeeded(),
            background_subagent_succeeded("call-bg-late", "session-child"),
            child_frame(
                "session.text.delta",
                json!({ "sessionID": "session-1", "delta": "parent continued" }),
            ),
            parent_execution_succeeded(),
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
        .expect("start late-ack turn");
    let events = collect_to_completion(&mut rx).await;

    let completed: Vec<(usize, SubagentStatus)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                ..
            } if subagent_id == "session-child" => Some((index, *status)),
            _ => None,
        })
        .collect();
    assert_eq!(completed.len(), 1, "child completes once: {events:?}");
    assert_eq!(completed[0].1, SubagentStatus::Completed);
    let parent_continued = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::TextDelta { text, .. } if text == "parent continued"
            )
        })
        .expect("parent continuation present");
    assert!(
        completed[0].0 < parent_continued,
        "the late background ack must close the run before the parent continues: {events:?}"
    );
}

// A background child with no launcher acknowledgement at all is not left running when the parent
// turn finishes; the turn-end close emits its completion.
#[tokio::test]
async fn background_child_without_launcher_ack_is_completed_at_turn_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-bg-missing", "subagent"),
            parent_tool_called(
                "call-bg-missing",
                json!({ "prompt": "Inspect", "description": "Missing ack child" }),
            ),
            child_session_created(),
            child_text("background answer"),
            child_execution_succeeded(),
            parent_execution_succeeded(),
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
        .expect("start missing-ack turn");
    let events = collect_to_completion(&mut rx).await;

    let completed: Vec<SubagentStatus> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                ..
            } if subagent_id == "session-child" => Some(*status),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed,
        vec![SubagentStatus::Completed],
        "a background child without a launcher ack must still complete: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
            .count(),
        1,
        "the parent turn still completes: {events:?}"
    );
}

// A blocking launcher keeps its tool-result failure correction: the child's own terminal success
// is held until the launcher's tool failure arrives, which closes the run as Failed.
#[tokio::test]
async fn blocking_launcher_failure_corrects_a_completed_child_terminal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-blocking", "task"),
            parent_tool_called(
                "call-blocking",
                json!({ "prompt": "Inspect", "description": "Blocking child" }),
            ),
            child_session_created(),
            child_text("child answer"),
            child_execution_succeeded(),
            child_frame(
                "session.tool.failed",
                json!({
                    "sessionID": "session-1",
                    "id": "call-blocking",
                    "error": { "type": "tool_error", "message": "launcher failed" },
                    "executed": true,
                }),
            ),
            parent_execution_succeeded(),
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
        .expect("start blocking-failure turn");
    let events = collect_to_completion(&mut rx).await;
    let completed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                ..
            } if subagent_id == "session-child" => Some((*status, result_preview.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(completed.len(), 1, "child completes once: {events:?}");
    assert_eq!(completed[0].0, SubagentStatus::Failed);
    assert!(
        completed[0]
            .1
            .as_deref()
            .is_some_and(|preview| preview.contains("launcher failed")),
        "the launcher failure text is the preview: {completed:?}"
    );
}

// A follow-up round resets `tool_finished`: a blocking follow-up waits for its own tool result
// instead of closing at the child terminal with round one's state.
#[tokio::test]
async fn follow_up_round_resets_tool_finished_for_blocking_launcher() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-one", "task"),
            parent_tool_called(
                "call-one",
                json!({ "prompt": "Round one", "description": "Blocking child" }),
            ),
            child_session_created(),
            child_text("round one"),
            child_execution_succeeded(),
            child_frame(
                "session.tool.success",
                json!({
                    "sessionID": "session-1",
                    "id": "call-one",
                    "content": [{"type": "text", "text": "round one done"}],
                    "executed": true,
                }),
            ),
            parent_tool_started("call-two", "task"),
            parent_tool_called(
                "call-two",
                json!({
                    "sessionID": "session-child",
                    "prompt": "Round two",
                    "description": "Blocking child again",
                }),
            ),
            child_execution_started(),
            child_text("round two"),
            child_execution_succeeded(),
            child_frame(
                "session.tool.success",
                json!({
                    "sessionID": "session-1",
                    "id": "call-two",
                    "content": [{"type": "text", "text": "round two done"}],
                    "executed": true,
                }),
            ),
            parent_execution_succeeded(),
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
        .expect("start blocking follow-up turn");
    let events = collect_to_completion(&mut rx).await;
    let completions: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                ..
            } if subagent_id == "session-child" => Some((*status, result_preview.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(completions.len(), 2, "both rounds complete: {events:?}");
    assert_eq!(completions[0].0, SubagentStatus::Completed);
    assert_eq!(completions[1].0, SubagentStatus::Completed);
    assert!(
        completions[0]
            .1
            .as_deref()
            .is_some_and(|preview| preview.contains("round one done")),
        "round one keeps its preview: {completions:?}"
    );
    assert!(
        completions[1]
            .1
            .as_deref()
            .is_some_and(|preview| preview.contains("round two done")),
        "the reopened blocking round must wait for its own tool result: {completions:?}"
    );
}

// Cancelling a turn interrupts the parent and every still-open child session concurrently; one
// child that answers 404 or 500 never blocks the remaining interrupts.
#[tokio::test]
async fn cancel_cascades_interrupt_to_live_children_and_tolerates_failures() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-a", "subagent"),
            parent_tool_called("call-a", json!({ "prompt": "A", "description": "Child A" })),
            child_frame(
                "session.created",
                json!({ "sessionID": "child-a", "parentID": "session-1", "title": "Child A" }),
            ),
            parent_tool_started("call-b", "subagent"),
            parent_tool_called("call-b", json!({ "prompt": "B", "description": "Child B" })),
            child_frame(
                "session.created",
                json!({ "sessionID": "child-b", "parentID": "session-1", "title": "Child B" }),
            ),
            parent_tool_started("call-c", "subagent"),
            parent_tool_called("call-c", json!({ "prompt": "C", "description": "Child C" })),
            child_frame(
                "session.created",
                json!({ "sessionID": "child-c", "parentID": "session-1", "title": "Child C" }),
            ),
        ],
        "recovered final",
    )
    .await;
    server
        .fail_interrupt("child-a", StatusCode::NOT_FOUND)
        .await;
    server
        .fail_interrupt("child-b", StatusCode::INTERNAL_SERVER_ERROR)
        .await;
    let adapter = OpenCodeAdapter::new()
        .with_server_url(server.url.clone())
        .with_password("secret".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start cascade cancel turn");
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut started = 0;
        while started < 3 {
            match rx.recv().await {
                Some(NormalizedAgentEvent::SubagentStarted { .. }) => started += 1,
                Some(_) => {}
                None => panic!("event stream closed before all children started"),
            }
        }
    })
    .await
    .expect("all three children must be announced");

    adapter.cancel(&handle).await.expect("cancel turn");
    let requests = server.state.requests.lock().await;
    let paths: Vec<&str> = requests.iter().map(|entry| entry.path.as_str()).collect();
    let parent = paths
        .iter()
        .position(|path| *path == "/api/session/session-1/interrupt")
        .unwrap_or_else(|| panic!("parent interrupt was not posted: {paths:?}"));
    for child in ["child-a", "child-b", "child-c"] {
        let index = paths
            .iter()
            .position(|path| *path == format!("/api/session/{child}/interrupt"))
            .unwrap_or_else(|| panic!("child {child} interrupt was not posted: {paths:?}"));
        assert!(
            parent < index,
            "the parent interrupt must be posted before the children: {paths:?}"
        );
    }
}

// Two children launched within one millisecond can announce their `session.created` frames in the
// opposite order. The announcement carries the launch description as its title, so the tracker
// must pair by title instead of consuming the launch queue in FIFO order.
#[tokio::test]
async fn concurrent_session_created_matches_launches_by_title() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-a", "subagent"),
            parent_tool_called(
                "call-a",
                json!({ "description": "Task-A list directory", "prompt": "Task-A prompt" }),
            ),
            parent_tool_started("call-b", "subagent"),
            parent_tool_called(
                "call-b",
                json!({ "description": "Task-B read a.txt", "prompt": "Task-B prompt" }),
            ),
            child_session_created_as("child-b", "Task-B read a.txt"),
            child_session_created_as("child-a", "Task-A list directory"),
            background_subagent_succeeded("call-a", "child-a"),
            background_subagent_succeeded("call-b", "child-b"),
            child_frame(
                "session.execution.succeeded",
                json!({ "sessionID": "child-a" }),
            ),
            child_frame(
                "session.execution.succeeded",
                json!({ "sessionID": "child-b" }),
            ),
            parent_execution_succeeded(),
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
        .expect("start concurrent children turn");
    let events = collect_to_completion(&mut rx).await;

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                title,
                prompt,
                ..
            } => Some((
                subagent_id.clone(),
                parent_tool_call_id.clone(),
                title.clone(),
                prompt.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        started.len(),
        2,
        "each child starts once without a calibration event: {events:?}"
    );
    let task_a = started
        .iter()
        .find(|(subagent_id, ..)| subagent_id == "child-a")
        .unwrap_or_else(|| panic!("Task-A child missing: {events:?}"));
    let task_b = started
        .iter()
        .find(|(subagent_id, ..)| subagent_id == "child-b")
        .unwrap_or_else(|| panic!("Task-B child missing: {events:?}"));
    assert_eq!(task_a.1.as_deref(), Some("call-a"));
    assert_eq!(task_a.2, "Task-A list directory");
    assert_eq!(task_a.3, "Task-A prompt");
    assert_eq!(task_b.1.as_deref(), Some("call-b"));
    assert_eq!(task_b.2, "Task-B read a.txt");
    assert_eq!(task_b.3, "Task-B prompt");
}

// The real v2 background acknowledgement arrives before the child's own first
// `session.execution.started`; that first start must not clear the background/tool-finished state,
// so the child's terminal closes immediately instead of waiting for the parent turn to end.
#[tokio::test]
async fn background_ack_survives_the_child_first_execution_started() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-bg", "subagent"),
            parent_tool_called(
                "call-bg",
                json!({ "prompt": "Inspect", "description": "Background child" }),
            ),
            child_session_created(),
            background_subagent_succeeded("call-bg", "session-child"),
            child_execution_started(),
            child_text("background answer"),
            child_execution_succeeded(),
            child_frame(
                "session.text.delta",
                json!({ "sessionID": "session-1", "delta": "parent continued" }),
            ),
            parent_execution_succeeded(),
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
        .expect("start first-start background turn");
    let events = collect_to_completion(&mut rx).await;

    let completed: Vec<(usize, Option<String>)> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                ..
            } if subagent_id == "session-child" && *status == SubagentStatus::Completed => {
                Some((index, result_preview.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(completed.len(), 1, "the child completes once: {events:?}");
    let parent_continued = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::TextDelta { text, .. } if text == "parent continued"
            )
        })
        .expect("parent continuation present");
    assert!(
        completed[0].0 < parent_continued,
        "the child's own terminal must close the run before the parent continues: {events:?}"
    );
    assert!(
        !completed[0]
            .1
            .as_deref()
            .is_some_and(|preview| preview.contains("working in the background")),
        "the background acknowledgement is never the result preview: {completed:?}"
    );
}

// When two concurrent launches share one title, FIFO first pairs them in the wrong order; the
// exact `metadata.sessionID` on each background acknowledgement must emit a calibration start with
// the corrected tool call, and the children then close at their own terminals.
#[tokio::test]
async fn exact_tool_success_identity_calibrates_a_swapped_fifo_pairing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-a", "subagent"),
            parent_tool_called(
                "call-a",
                json!({ "description": "Same title", "prompt": "A prompt" }),
            ),
            parent_tool_started("call-b", "subagent"),
            parent_tool_called(
                "call-b",
                json!({ "description": "Same title", "prompt": "B prompt" }),
            ),
            child_session_created_as("child-b", "Same title"),
            child_session_created_as("child-a", "Same title"),
            background_subagent_succeeded("call-a", "child-a"),
            background_subagent_succeeded("call-b", "child-b"),
            child_frame(
                "session.execution.succeeded",
                json!({ "sessionID": "child-a" }),
            ),
            child_frame(
                "session.execution.succeeded",
                json!({ "sessionID": "child-b" }),
            ),
            parent_execution_succeeded(),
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
        .expect("start swapped children turn");
    let events = collect_to_completion(&mut rx).await;

    let mut latest: std::collections::HashMap<String, Option<String>> =
        std::collections::HashMap::new();
    for event in &events {
        if let NormalizedAgentEvent::SubagentStarted {
            subagent_id,
            parent_tool_call_id,
            ..
        } = event
        {
            latest.insert(subagent_id.clone(), parent_tool_call_id.clone());
        }
    }
    assert_eq!(
        latest.get("child-a").cloned().flatten().as_deref(),
        Some("call-a"),
        "the exact child identity repairs the swapped launch pairing: {events:?}"
    );
    assert_eq!(
        latest.get("child-b").cloned().flatten().as_deref(),
        Some("call-b"),
        "the exact child identity repairs the swapped launch pairing: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                NormalizedAgentEvent::SubagentCompleted { status, .. }
                    if *status == SubagentStatus::Completed
            ))
            .count(),
        2,
        "both children complete: {events:?}"
    );
}

// A follow-up tool call rejected before it ran (for example a missing argument) must not close the
// child's previous successful round as failed; the child's own terminal stays authoritative.
#[tokio::test]
async fn failed_follow_up_launcher_does_not_close_the_previous_round() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "secret",
        vec![
            parent_tool_started("call-one", "subagent"),
            parent_tool_called(
                "call-one",
                json!({ "prompt": "Inspect", "description": "Background child" }),
            ),
            child_session_created(),
            background_subagent_succeeded("call-one", "session-child"),
            child_execution_started(),
            child_text("round one"),
            child_execution_succeeded(),
            parent_tool_started("call-bad", "subagent"),
            parent_tool_called(
                "call-bad",
                json!({
                    "sessionID": "session-child",
                    "description": "Bad follow-up",
                    "prompt": "Bad follow-up",
                }),
            ),
            child_frame(
                "session.tool.failed",
                json!({
                    "sessionID": "session-1",
                    "id": "call-bad",
                    "error": { "type": "tool_error", "message": "agent: Missing key" },
                    "executed": true,
                }),
            ),
            parent_execution_succeeded(),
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
        .expect("start failed follow-up turn");
    let events = collect_to_completion(&mut rx).await;

    let completions: Vec<SubagentStatus> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                ..
            } if subagent_id == "session-child" => Some(*status),
            _ => None,
        })
        .collect();
    assert_eq!(
        completions,
        vec![SubagentStatus::Completed],
        "a rejected follow-up must not rewrite the previous successful round: {events:?}"
    );
}

/// Writes a fake `opencode serve` that records each spawn and a termination marker, then
/// announces `url` and stays alive until signalled.
#[cfg(unix)]
fn write_lightweight_isolation_managed_script(
    dir: &Path,
    name: &str,
    password: &str,
    url: &str,
    marker: &Path,
    spawn_log: &Path,
) -> PathBuf {
    let executable = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
trap 'printf x > "{marker}"; exit 0' TERM INT
printf 'spawn\n' >> "{spawn_log}"
printf 'server listening on {url}\n'
printf 'server password {password}\n'
while :; do sleep 1; done
"#,
        marker = marker.display(),
        spawn_log = spawn_log.display(),
        url = url,
        password = password,
    );
    std::fs::write(&executable, script).expect("write isolation executable");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
        .expect("make isolation executable runnable");
    executable
}

#[cfg(unix)]
#[tokio::test]
async fn lightweight_generation_never_shares_the_managed_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock(
        "managed-pass",
        vec![
            json!({"type":"session.text.delta","data":{"sessionID":"session-1","assistantMessageID":"msg-1","ordinal":0,"delta":"lw answer"}}).to_string(),
            json!({"type":"session.execution.succeeded","data":{"sessionID":"session-1"}}).to_string(),
        ],
        "recovered final",
    )
    .await;
    server
        .set_catalog(json!({
            "data": [catalog_model("gateway", "deepseek-v4.1-flash", "DeepSeek V4.1 Flash (latest)", true, &["high"])]
        }))
        .await;
    let marker = dir.path().join("terminated.marker");
    let spawn_log = dir.path().join("spawns.log");
    let executable = write_lightweight_isolation_managed_script(
        dir.path(),
        "fake-opencode-lightweight.sh",
        "managed-pass",
        &server.url,
        &marker,
        &spawn_log,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_idle_reap_secs(Duration::from_millis(50));
    let spawn_count = || {
        std::fs::read_to_string(&spawn_log)
            .map(|log| log.lines().filter(|line| *line == "spawn").count())
            .unwrap_or(0)
    };

    let text = adapter
        .generate_lightweight(LightweightRequest {
            kind: LightweightKind::BranchName,
            prompt: "name the branch".to_owned(),
            model: Some("opencode-fake".to_owned()),
            timeout: Duration::from_secs(5),
        })
        .await
        .expect("lightweight generation");
    assert_eq!(text, "lw answer");
    wait_for_marker(&marker).await;
    assert_eq!(
        spawn_count(),
        1,
        "lightweight generation starts one dedicated server"
    );
    let discovered = adapter.list_models().await.expect("discovery");
    assert_eq!(
        discovered
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["opencode/default"],
        "lightweight must not populate the shared managed server entry: {discovered:?}"
    );

    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start real managed turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "real turn did not complete: {events:?}"
    );
    assert_eq!(
        spawn_count(),
        2,
        "a real turn must start its own shared server instead of reusing the lightweight one"
    );
    let catalog = adapter.list_models().await.expect("shared discovery");
    assert_eq!(
        catalog
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["gateway/deepseek-v4.1-flash"],
        "the real turn's shared server serves its catalog: {catalog:?}"
    );

    let reused = adapter
        .generate_lightweight(LightweightRequest {
            kind: LightweightKind::BranchName,
            prompt: "name the branch again".to_owned(),
            model: Some("opencode-fake".to_owned()),
            timeout: Duration::from_secs(5),
        })
        .await
        .expect("lightweight reuse of shared server");
    assert_eq!(reused, "lw answer");
    assert_eq!(
        spawn_count(),
        2,
        "lightweight generation reuses an already running shared server"
    );
    let still_running = adapter.list_models().await.expect("shared discovery again");
    assert_eq!(
        still_running
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["gateway/deepseek-v4.1-flash"],
        "the shared server must stay registered after lightweight generation: {still_running:?}"
    );
    drop(adapter);
}

const POOL_THREAD_PREFIX: &str = "pool-p0-thread-";
const POOL_WORKER_PREFIX: &str = "pool-p0-worker-";

#[cfg(unix)]
fn pool_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Grants scoped browser access only for this test's unique thread/worker names so a process-wide
/// provider installed for one test cannot change the MCP config of any sibling test.
#[cfg(unix)]
struct PoolRecordingProvider {
    calls: Arc<StdMutex<Vec<BrowserMcpBinding>>>,
}

#[cfg(unix)]
impl BrowserMcpProvider for PoolRecordingProvider {
    fn issue_access<'a>(
        &'a self,
        binding: &'a BrowserMcpBinding,
    ) -> Pin<Box<dyn Future<Output = Option<BrowserMcpAccess>> + Send + 'a>> {
        Box::pin(async move {
            let thread = binding.thread_id.as_deref().unwrap_or_default();
            let granted = if binding.agent_team_leaf {
                binding
                    .agent_team_run_id
                    .as_deref()
                    .is_some_and(|run_id| run_id.starts_with(POOL_WORKER_PREFIX))
            } else {
                thread.starts_with(POOL_THREAD_PREFIX)
            };
            if !granted {
                return None;
            }
            let token = if binding.agent_team_leaf {
                format!(
                    "leaf-token:{}",
                    binding.agent_team_run_id.as_deref().unwrap_or_default()
                )
            } else {
                format!("controller-token:{thread}")
            };
            let expires_at_ms = if thread.ends_with("-expiring") {
                Some(pool_now_ms() + 60_000)
            } else {
                Some(pool_now_ms() + 3_600_000)
            };
            self.calls
                .lock()
                .expect("record lock")
                .push(binding.clone());
            Some(BrowserMcpAccess {
                base_url: "http://127.0.0.1:7420".to_owned(),
                token,
                actor: binding.actor.clone(),
                project_id: binding.project_id.clone(),
                thread_id: binding.thread_id.clone(),
                subagent_id: binding.subagent_id.clone(),
                restricted_browser_only: binding.restricted_browser_only,
                session_ids: binding.session_ids.clone(),
                expires_at_ms,
            })
        })
    }
}

#[cfg(unix)]
struct ClearBrowserProvider;

#[cfg(unix)]
impl Drop for ClearBrowserProvider {
    fn drop(&mut self) {
        browser_mcp::clear_provider();
    }
}

/// Writes a fake `opencode serve` that appends each spawn's `OPENCODE_CONFIG_CONTENT` as one line
/// to `config_log` and records a TERM trap in `kill_log`.
#[cfg(unix)]
fn write_pool_recording_managed_script(
    dir: &Path,
    name: &str,
    password: &str,
    url: &str,
    config_log: &Path,
    kill_log: &Path,
) -> PathBuf {
    let executable = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
trap 'printf "killed\n" >> "{kill_log}"; exit 0' TERM INT
printf '%s\n' "$OPENCODE_CONFIG_CONTENT" >> "{config_log}"
printf 'server listening on {url}\n'
printf 'server password {password}\n'
while :; do sleep 1; done
"#,
        kill_log = kill_log.display(),
        config_log = config_log.display(),
        url = url,
        password = password,
    );
    std::fs::write(&executable, script).expect("write pool recording executable");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))
        .expect("make pool recording executable runnable");
    executable
}

#[cfg(unix)]
fn recorded_pool_configs(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read config log {}: {error}", path.display()))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("config log line is JSON"))
        .collect()
}

#[cfg(unix)]
fn pool_config_bearer(config: &Value) -> Option<String> {
    config
        .pointer("/mcp/servers/braid-browser/headers/Authorization")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(unix)]
async fn run_pool_turn(
    adapter: &OpenCodeAdapter,
    dir: &Path,
    thread_id: &str,
    turn_id: &str,
    leaf: bool,
    run_id: Option<&str>,
) {
    let mut turn = ctx(dir, None);
    turn.thread_id = thread_id.to_owned();
    turn.turn_id = turn_id.to_owned();
    turn.agent_team_leaf = leaf;
    turn.agent_team_run_id = run_id.map(str::to_owned);
    let (tx, mut rx) = mpsc::channel(64);
    adapter.start_turn(turn, tx).await.expect("start pool turn");
    let events = collect_to_completion(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "pool turn {turn_id} did not complete: {events:?}"
    );
}

/// Proves server pool isolation across probe, controller, leaf, and expiry scopes in one real
/// sequence: an on-demand model probe never asks for a token, every controller thread gets an
/// isolated server/token, leaf workers share the leaf server, each thread reuses its own server,
/// and a controller token near expiry rebuilds its server.
#[cfg(unix)]
#[tokio::test]
async fn managed_pool_is_scoped_by_probe_controller_thread_leaf_and_token_expiry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let server = start_mock("managed-pass", succeeded_script(), "recovered final").await;
    server
        .set_catalog(json!({
            "data": [
                catalog_model(
                    "gateway",
                    "deepseek-v4.1-flash",
                    "DeepSeek V4.1 Flash (latest)",
                    true,
                    &["high"]
                )
            ]
        }))
        .await;
    let config_log = dir.path().join("pool-configs.log");
    let kill_log = dir.path().join("pool-kills.log");
    let executable = write_pool_recording_managed_script(
        dir.path(),
        "fake-opencode-pool.sh",
        "managed-pass",
        &server.url,
        &config_log,
        &kill_log,
    );
    let adapter = OpenCodeAdapter::new()
        .with_executable(executable)
        .with_extension_home(dir.path().join("empty-home"))
        .with_idle_reap_secs(Duration::from_secs(3600));

    let calls = Arc::new(StdMutex::new(Vec::new()));
    browser_mcp::install_provider(Arc::new(PoolRecordingProvider {
        calls: Arc::clone(&calls),
    }));
    let _clear = ClearBrowserProvider;

    // 1. An on-demand probe starts the no-access probe server and never asks for a scoped token.
    let models = tokio::time::timeout(Duration::from_secs(10), adapter.list_models_on_demand())
        .await
        .expect("on-demand probe settles")
        .expect("on-demand discovery");
    assert_eq!(models[0].model_id, "gateway/deepseek-v4.1-flash");
    assert!(
        calls.lock().expect("record lock").is_empty(),
        "on-demand probe must not call the scoped access provider: {:?}",
        calls.lock().expect("record lock")
    );
    let configs = recorded_pool_configs(&config_log);
    assert_eq!(configs.len(), 1, "probe spawns exactly one server");
    assert!(
        pool_config_bearer(&configs[0]).is_none(),
        "probe config must not carry braid-browser MCP credentials: {}",
        configs[0]
    );
    assert!(
        !configs[0].to_string().contains("Bearer "),
        "probe config must not carry any bearer token: {}",
        configs[0]
    );

    // 2. Thread A controller gets its own server with a thread-A controller token.
    run_pool_turn(
        &adapter,
        dir.path(),
        "pool-p0-thread-a",
        "pool-p0-turn-a1",
        false,
        None,
    )
    .await;
    let recorded = calls.lock().expect("record lock").clone();
    assert_eq!(
        recorded.len(),
        1,
        "controller turn resolves one binding: {recorded:?}"
    );
    assert_eq!(recorded[0].thread_id.as_deref(), Some("pool-p0-thread-a"));
    assert!(!recorded[0].agent_team_leaf);
    assert_eq!(recorded[0].agent_team_run_id, None);
    let configs = recorded_pool_configs(&config_log);
    assert_eq!(
        configs.len(),
        2,
        "thread-A controller spawns its own server"
    );
    assert_eq!(
        pool_config_bearer(&configs[1]).as_deref(),
        Some("Bearer controller-token:pool-p0-thread-a"),
        "controller server must carry its exact thread-A controller token"
    );

    // 3. Repeating thread A reuses the same controller server without another spawn.
    run_pool_turn(
        &adapter,
        dir.path(),
        "pool-p0-thread-a",
        "pool-p0-turn-a2",
        false,
        None,
    )
    .await;
    assert_eq!(
        calls.lock().expect("record lock").len(),
        2,
        "thread-A turn resolves access again"
    );
    assert_eq!(
        recorded_pool_configs(&config_log).len(),
        2,
        "thread-A controller reuses its pooled server"
    );

    // 4. A leaf worker lands on the separate leaf server with leaf scope only.
    run_pool_turn(
        &adapter,
        dir.path(),
        "pool-p0-thread-a",
        "pool-p0-turn-leaf-1",
        true,
        Some("pool-p0-worker-1"),
    )
    .await;
    let recorded = calls.lock().expect("record lock").clone();
    assert_eq!(recorded.len(), 3);
    assert!(recorded[2].agent_team_leaf);
    assert_eq!(
        recorded[2].agent_team_run_id.as_deref(),
        Some("pool-p0-worker-1")
    );
    let configs = recorded_pool_configs(&config_log);
    assert_eq!(
        configs.len(),
        3,
        "leaf worker spawns the separate leaf server"
    );
    assert_eq!(
        pool_config_bearer(&configs[2]).as_deref(),
        Some("Bearer leaf-token:pool-p0-worker-1"),
        "leaf server must carry the leaf token, never controller identity"
    );

    // 5. A second leaf worker reuses the leaf server; its binding is still leaf scoped.
    run_pool_turn(
        &adapter,
        dir.path(),
        "pool-p0-thread-a",
        "pool-p0-turn-leaf-2",
        true,
        Some("pool-p0-worker-2"),
    )
    .await;
    let recorded = calls.lock().expect("record lock").clone();
    assert_eq!(recorded.len(), 4);
    assert!(recorded[3].agent_team_leaf);
    assert_eq!(
        recorded[3].agent_team_run_id.as_deref(),
        Some("pool-p0-worker-2")
    );
    assert!(
        !recorded[3]
            .thread_id
            .as_deref()
            .unwrap_or_default()
            .is_empty()
    );
    assert_eq!(
        recorded_pool_configs(&config_log).len(),
        3,
        "leaf workers share the single leaf server"
    );

    // 6. Thread B controller gets an independent server and token.
    run_pool_turn(
        &adapter,
        dir.path(),
        "pool-p0-thread-b",
        "pool-p0-turn-b1",
        false,
        None,
    )
    .await;
    let recorded = calls.lock().expect("record lock").clone();
    assert_eq!(recorded.len(), 5);
    assert_eq!(recorded[4].thread_id.as_deref(), Some("pool-p0-thread-b"));
    let configs = recorded_pool_configs(&config_log);
    assert_eq!(
        configs.len(),
        4,
        "thread-B controller spawns its own server"
    );
    assert_eq!(
        pool_config_bearer(&configs[3]).as_deref(),
        Some("Bearer controller-token:pool-p0-thread-b")
    );
    assert_ne!(
        pool_config_bearer(&configs[3]),
        pool_config_bearer(&configs[1])
    );

    // 7. A controller whose token is within the refresh margin rebuilds on the next same-key turn.
    run_pool_turn(
        &adapter,
        dir.path(),
        "pool-p0-thread-expiring",
        "pool-p0-turn-expiring-1",
        false,
        None,
    )
    .await;
    let configs = recorded_pool_configs(&config_log);
    assert_eq!(configs.len(), 5, "expiring controller spawns once");
    assert_eq!(
        pool_config_bearer(&configs[4]).as_deref(),
        Some("Bearer controller-token:pool-p0-thread-expiring")
    );
    run_pool_turn(
        &adapter,
        dir.path(),
        "pool-p0-thread-expiring",
        "pool-p0-turn-expiring-2",
        false,
        None,
    )
    .await;
    let configs = recorded_pool_configs(&config_log);
    assert_eq!(
        configs.len(),
        6,
        "a controller token nearing expiry must rebuild its server on the next same-key turn"
    );
    assert_eq!(
        pool_config_bearer(&configs[5]).as_deref(),
        Some("Bearer controller-token:pool-p0-thread-expiring")
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while kill_count(&kill_log) < 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the expired controller server must be terminated before it is rebuilt");
    assert_eq!(
        kill_count(&kill_log),
        1,
        "only the expired controller server may be terminated before the pool overflows"
    );

    // 8. The pool now holds five keys (probe, controller A, leaf, controller B, rebuilt expiring
    // controller). Four more controller threads push one insertion past the capacity of eight,
    // so the least recently used unoccupied server (the probe server) is evicted and terminated.
    for suffix in ["c", "d", "e", "f"] {
        run_pool_turn(
            &adapter,
            dir.path(),
            &format!("pool-p0-thread-{suffix}"),
            &format!("pool-p0-turn-{suffix}"),
            false,
            None,
        )
        .await;
    }
    let recorded = calls.lock().expect("record lock").clone();
    assert_eq!(
        recorded.len(),
        11,
        "four overflow controller turns resolve four more bindings: {recorded:?}"
    );
    for (offset, suffix) in ["c", "d", "e", "f"].into_iter().enumerate() {
        assert_eq!(
            recorded[7 + offset].thread_id.as_deref(),
            Some(format!("pool-p0-thread-{suffix}").as_str())
        );
    }
    let configs = recorded_pool_configs(&config_log);
    assert_eq!(
        configs.len(),
        10,
        "four overflow controller threads each spawn one managed server"
    );
    for (offset, suffix) in ["c", "d", "e", "f"].into_iter().enumerate() {
        assert_eq!(
            pool_config_bearer(&configs[6 + offset]).as_deref(),
            Some(format!("Bearer controller-token:pool-p0-thread-{suffix}").as_str()),
            "overflow controller {suffix} carries its own thread token"
        );
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while kill_count(&kill_log) < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("inserting past the pool capacity must terminate the least recently used idle server");
    assert!(
        kill_count(&kill_log) >= 2,
        "the LRU eviction must terminate one additional server: {}",
        kill_log.display()
    );

    drop(adapter);
}
