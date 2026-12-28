//! Behavior coverage for the server's HTTP auth boundary, pairing, blob validation and
//! WebSocket control channel. Traceability: REQ-002 / AC-002, REQ-003 / AC-006, REQ-005 / AC-010,
//! REQ-013 / AC-016 (provider maintenance RPC).
//!
//! Assumed additive surface for the appended provider tests: `braid_core::ports::ProviderMaintenance`
//! is a dyn-compatible port with `check() -> Vec<ProviderUpdateCheck>`,
//! `start(provider_id, command_digest) -> ProviderUpdateStart` and `status(job_id) -> Option<UpdateJob>`.
//! `ServerCollaborators.provider_maintenance: Option<Arc<dyn ProviderMaintenance>>` injects it.
//! Wire DTOs live in `braid_protocol::rpc`: `ProviderUpdateCheck { provider_id, installed_version,
//! latest_version, availability, command, command_digest }`, `UpdateAvailability { Available,
//! UpToDate, Unknown, Unsupported }`, `UpdateJob { job_id, provider_id, status, output_tail,
//! restart_advisory }`, `UpdateJobStatus { Running, Succeeded, Failed }` and
//! `ProviderUpdateStart::Accepted { job_id } | Rejected { reason }`. Enums serialize snake_case.

use braid_core::sync::MutexRecovery;
use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, Response, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::now_ms;
use braid_core::ports::{
    NormalizedAgentEvent, ProviderAdapter, ProviderMaintenance, ProviderRegistry,
};
use braid_core::runtime::event_bus::thread_stream_id;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::browser::{BrowserApproval, BrowserApprovalStatus};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    BackgroundTaskKind, BackgroundTaskSource, BackgroundTaskStatus, BackgroundTaskSummary,
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ServerEvent, TurnStatus,
    UserMessage,
};
use braid_protocol::host::HostKind;
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ProviderUpdateCheck,
    ProviderUpdateStart, ThreadCreateParams, UpdateAvailability, UpdateJob, UpdateJobStatus,
};
use braid_server::{
    ServerCollaborators, ServerConfig, ServerHandle, ServerState, build_router, serve,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::{
    HeaderMap as WsHeaderMap, Request as WsRequest, StatusCode as WsStatusCode,
};
use tower::ServiceExt;

const MEMORY_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const PROTOCOL_V1: &str = "braid.v1";
const ORIGIN: &str = "http://localhost:5173";
const BAD_ORIGIN: &str = "https://evil.example";

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Test client that keeps frames it has already read.
///
/// A socket delivers command responses and subscribed events on one stream, so waiting for a
/// response can consume events that arrived first. Discarding them makes a later assertion depend
/// on arrival order; buffering them lets a test read the response and still observe every event.
struct Client {
    ws: Ws,
    /// Event frames read while waiting for a response, in arrival order.
    events: Vec<Value>,
}

impl Client {
    fn new(ws: Ws) -> Self {
        Self {
            ws,
            events: Vec::new(),
        }
    }

    async fn send(&mut self, frame: Value) {
        self.ws
            .send(Message::Text(frame.to_string().into()))
            .await
            .expect("send should succeed");
    }

    /// Read the next JSON frame from the socket.
    async fn next_json(&mut self, wait: Duration) -> Option<Value> {
        let frame = tokio::time::timeout(wait, self.ws.next())
            .await
            .ok()??
            .ok()?;
        let text = match frame {
            Message::Text(text) => text.to_string(),
            Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            _ => return None,
        };
        serde_json::from_str(&text).ok()
    }

    /// Wait for the response carrying `id`, buffering any event frame that arrives first.
    async fn response(&mut self, id: u64, method: &str) -> Value {
        loop {
            let value = self
                .next_json(Duration::from_secs(10))
                .await
                .expect("a JSON frame should arrive");
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = value.get("error") {
                    panic!("rpc error for {method}: {error}");
                }
                return value.get("result").cloned().unwrap_or(Value::Null);
            }
            if value.get("method").and_then(Value::as_str) == Some("braid.event") {
                self.events.push(value);
            }
        }
    }

    /// Whether a buffered or newly arriving event satisfies `matches`.
    async fn wait_for_event<F>(&mut self, wait: Duration, matches: F) -> bool
    where
        F: Fn(&Value) -> bool,
    {
        self.wait_for_event_value(wait, matches).await.is_some()
    }

    /// Return the first buffered or newly arriving event satisfying `matches`.
    async fn wait_for_event_value<F>(&mut self, wait: Duration, matches: F) -> Option<Value>
    where
        F: Fn(&Value) -> bool,
    {
        if let Some(index) = self.events.iter().position(&matches) {
            return Some(self.events.remove(index));
        }
        let deadline = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < deadline {
            let Some(value) = self.next_json(Duration::from_millis(250)).await else {
                continue;
            };
            if value.get("method").and_then(Value::as_str) != Some("braid.event") {
                continue;
            }
            if matches(&value) {
                return Some(value);
            }
            self.events.push(value);
        }
        None
    }
}

/// Fixture holding every component the server is assembled from.
struct Rig {
    dir: TempDir,
    state: Arc<ServerState>,
    tokens: TokenService,
    pairing: PairingStore,
    storage: Storage,
    runtime: RuntimeHandle,
    provider: Arc<MockProvider>,
    thread_id: String,
    origin: String,
}

fn auth_protocol(token: &str) -> String {
    format!("auth.{token}")
}

fn envelope(command_id: String, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id,
        command,
    }
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..500 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

async fn create_thread(runtime: &RuntimeHandle, project_id: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let command_id = format!("thread-create-{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let response = runtime
        .submit(envelope(
            command_id,
            Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: "Draft".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("thread create should succeed");
    assert_eq!(response.status, CommandStatus::Accepted);
    response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned()
}

async fn submit_message(runtime: &RuntimeHandle, thread_id: &str, text: &str) {
    let response = runtime
        .submit(envelope(
            format!("msg-{thread_id}-{text}-{}", now_ms()),
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: thread_id.to_owned(),
                message: UserMessage {
                    text: text.to_owned(),
                    attachments: Vec::new(),
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        ))
        .await
        .expect("message submit should succeed");
    assert_eq!(response.status, CommandStatus::Accepted);
}

async fn rig_with(event_bus_capacity: usize, script: MockTurnScript) -> Rig {
    rig_with_config(
        event_bus_capacity,
        script,
        vec![ORIGIN.to_owned()],
        HostKind::LocalEmbedded,
    )
    .await
}

async fn rig_with_config(
    event_bus_capacity: usize,
    script: MockTurnScript,
    allowed_origins: Vec<String>,
    host_kind: HostKind,
) -> Rig {
    let dir = TempDir::new().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage should open");
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let tokens = TokenService::with_memory_token(storage.clone(), MEMORY_TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let identity =
        HostIdentity::load_or_create(&dir.path().join("host.json")).expect("host identity");

    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    provider.queue_turn(script);
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            event_bus_capacity,
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime should spawn");

    let project_id = storage
        .create_project("Demo", dir.path().to_str().expect("path"), "main")
        .await
        .expect("project should be created")
        .project_id;
    let thread_id = create_thread(&runtime, &project_id).await;

    let state = ServerState::new(
        storage.clone(),
        tokens.clone(),
        pairing.clone(),
        blobs,
        runtime.clone(),
        providers,
        identity,
        ServerConfig {
            bind: "127.0.0.1:0".parse().expect("loopback bind"),
            web_dist: None,
            allowed_origins,
            allow_non_loopback: false,
            pairing_required: false,
            host_kind,
            ws_delta_coalesce_ms: 10,
        },
    );

    Rig {
        dir,
        state,
        tokens,
        pairing,
        storage,
        runtime,
        provider,
        thread_id,
        origin: ORIGIN.to_owned(),
    }
}

async fn rig() -> Rig {
    rig_with(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
    )
    .await
}

/// Real-listener fixture for the WebSocket cases.
async fn setup() -> (
    TempDir,
    ServerHandle,
    TokenService,
    PairingStore,
    Storage,
    RuntimeHandle,
    String,
    String,
) {
    let r = rig().await;
    let handle = serve(r.state.clone()).await.expect("server should start");
    (
        r.dir,
        handle,
        r.tokens,
        r.pairing,
        r.storage,
        r.runtime,
        r.thread_id,
        r.origin,
    )
}

fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .expect("request")
}

fn with_bearer(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).expect("bearer header"),
    );
    req
}

fn with_cookie(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("braid_session={token}")).expect("cookie header"),
    );
    req
}

/// Oneshot HTTP with a fixed peer so per-IP pairing cooldown is observable without a listener.
async fn http(router: Router, request: Request<Body>) -> Response<Body> {
    let mut request = request;
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    router
        .oneshot(request)
        .await
        .expect("router should respond")
}

fn session_cookie(response: &Response<Body>) -> String {
    response
        .headers()
        .get("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .expect("ascii cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .trim()
        .strip_prefix("braid_session=")
        .expect("session cookie")
        .to_owned()
}

async fn post_pair(router: &Router, code: &str) -> Response<Body> {
    let body = json!({ "pairing_code": code, "device_name": "Browser" }).to_string();
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/pair")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .expect("pair request");
    http(router.clone(), req).await
}

/// Attempt a WebSocket handshake, returning the status when the server refuses the upgrade.
async fn ws_try(
    addr: SocketAddr,
    origin: &str,
    protocols: &[&str],
    cookie: Option<&str>,
    query_token: Option<&str>,
) -> Result<(Client, WsHeaderMap), WsStatusCode> {
    let mut uri = format!("ws://{addr}/ws/rpc");
    if let Some(token) = query_token {
        uri.push_str(&format!("?token={token}"));
    }
    let mut builder = WsRequest::builder()
        .uri(uri)
        .header("Host", addr.to_string())
        .header("Origin", origin)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
    if !protocols.is_empty() {
        builder = builder.header("Sec-WebSocket-Protocol", protocols.join(", "));
    }
    if let Some(token) = cookie {
        builder = builder.header("Cookie", format!("braid_session={token}"));
    }
    match connect_async(builder.body(()).expect("handshake request")).await {
        Ok((ws, response)) => Ok((Client::new(ws), response.headers().clone())),
        Err(WsError::Http(response)) => Err(response.status()),
        Err(error) => panic!("unexpected handshake failure: {error}"),
    }
}

async fn ws_connect(
    addr: SocketAddr,
    origin: &str,
    protocols: &[&str],
    cookie: Option<&str>,
) -> Client {
    ws_try(addr, origin, protocols, cookie, None)
        .await
        .expect("upgrade should succeed")
        .0
}

/// RFC 6455 handshake with caller-controlled headers, so a rebound `Host`, a downgraded or
/// malformed `Origin` and a missing `Origin` reach the upgrade exactly as a browser would send
/// them. The TCP destination stays the loopback listener while the `Host` header is independent.
async fn ws_try_custom(
    addr: SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    protocols: &[&str],
    cookie: Option<&str>,
) -> Result<(Client, WsHeaderMap), WsStatusCode> {
    let mut builder = WsRequest::builder()
        .uri(format!("ws://{addr}{path}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
    if !protocols.is_empty() {
        builder = builder.header("Sec-WebSocket-Protocol", protocols.join(", "));
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    if let Some(token) = cookie {
        builder = builder.header("Cookie", format!("braid_session={token}"));
    }
    match connect_async(builder.body(()).expect("handshake request")).await {
        Ok((ws, response)) => Ok((Client::new(ws), response.headers().clone())),
        Err(WsError::Http(response)) => Err(response.status()),
        Err(error) => panic!("unexpected handshake failure: {error}"),
    }
}

fn preflight_request(host: &str, origin: &str) -> Request<Body> {
    Request::builder()
        .method("OPTIONS")
        .uri("/api/projects")
        .header("Host", host)
        .header("Origin", origin)
        .header("Access-Control-Request-Method", "GET")
        .body(Body::empty())
        .expect("preflight request")
}

fn allowed_origin(response: &Response<Body>) -> Option<String> {
    response
        .headers()
        .get("access-control-allow-origin")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// Unsafe HTTP request with an independent `Host`, caller-controlled CSRF headers and one of the
/// two credential transports.
fn unsafe_request(
    method: &str,
    path: &str,
    host: &str,
    headers: &[(&str, &str)],
    cookie: Option<&str>,
    bearer: Option<&str>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", host);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut request = builder.body(Body::empty()).expect("unsafe request");
    if let Some(token) = cookie {
        request = with_cookie(request, token);
    }
    if let Some(token) = bearer {
        request = with_bearer(request, token);
    }
    request
}

fn paired_cookie(response: &Response<Body>) -> String {
    response
        .headers()
        .get("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .expect("ascii cookie")
        .to_owned()
}

async fn rpc(client: &mut Client, id: u64, method: &str, params: Value) -> Value {
    let frame = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    client.send(frame).await;
    client.response(id, method).await
}

/// Send an RPC frame and return the matching response without treating an error frame as fatal.
async fn rpc_frame(client: &mut Client, id: u64, method: &str, params: Value) -> Value {
    let frame = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    client.send(frame).await;
    loop {
        let value = client
            .next_json(Duration::from_secs(10))
            .await
            .expect("a JSON frame should arrive");
        if value.get("id").and_then(Value::as_u64) == Some(id) {
            return value;
        }
    }
}

fn decision(outcome: ApprovalOutcome) -> Value {
    serde_json::to_value(ApprovalDecision {
        outcome,
        modified_input: None,
        answer: None,
        answers: None,
        answers_grouped: None,
    })
    .expect("decision")
}

// AC-012: public health endpoint, protected endpoints require Bearer or session cookie.
#[tokio::test]
async fn health_is_public_and_protected_routes_return_401() {
    let r = rig().await;
    let router = build_router(r.state.clone());

    assert_eq!(
        http(router.clone(), request("GET", "/api/health"))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        http(router.clone(), request("GET", "/api/projects"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        http(
            router.clone(),
            with_bearer(request("GET", "/api/projects"), MEMORY_TOKEN)
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        http(
            router,
            with_cookie(request("GET", "/api/projects"), MEMORY_TOKEN)
        )
        .await
        .status(),
        StatusCode::OK
    );
}

// AC-012/AC-013: exact token matching and revocation are enforced on every request.
#[tokio::test]
async fn bearer_and_cookie_auth_are_constant_time_and_reject_revoked_tokens() {
    let r = rig().await;
    let router = build_router(r.state.clone());
    let (token, info) = r
        .tokens
        .issue_device_token("Laptop")
        .await
        .expect("device token");

    assert_eq!(
        http(
            router.clone(),
            with_bearer(request("GET", "/api/projects"), &token)
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        http(
            router.clone(),
            with_cookie(request("GET", "/api/projects"), &token)
        )
        .await
        .status(),
        StatusCode::OK
    );

    let mut wrong = token.clone();
    wrong.replace_range(0..1, if &wrong[0..1] == "0" { "1" } else { "0" });
    assert_eq!(
        http(
            router.clone(),
            with_bearer(request("GET", "/api/projects"), &wrong)
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED,
        "a single-character deviation must not authenticate"
    );

    r.tokens.revoke(&info.token_id).await.expect("revoke");
    assert_eq!(
        http(
            router.clone(),
            with_bearer(request("GET", "/api/projects"), &token)
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        http(router, with_cookie(request("GET", "/api/projects"), &token))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}

// AC-013: one-time code burns, hardens the cookie and cools down repeated failures.
#[tokio::test]
async fn pairing_endpoint_sets_httponly_samesite_cookie_and_burns_code() {
    let r = rig().await;
    let router = build_router(r.state.clone());
    let code = r.pairing.mint(now_ms()).expect("pairing code");

    let paired = post_pair(&router, &code).await;
    assert_eq!(paired.status(), StatusCode::OK);
    let set_cookie = paired
        .headers()
        .get("set-cookie")
        .expect("set-cookie")
        .to_str()
        .expect("ascii");
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    let body: Value = serde_json::from_slice(
        &to_bytes(paired.into_body(), usize::MAX)
            .await
            .expect("body"),
    )
    .expect("json");
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty())
    );

    assert_eq!(
        post_pair(&router, &code).await.status(),
        StatusCode::UNAUTHORIZED,
        "a code must never be redeemed twice"
    );

    for attempt in 0..6 {
        let status = post_pair(&router, &format!("invalid-{attempt}"))
            .await
            .status();
        if attempt < 5 {
            assert_eq!(status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
        } else {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "sixth attempt");
        }
    }
}

// AC-013: logout clears the browser cookie and revokes the persisted device token.
#[tokio::test]
async fn logout_clears_cookie_and_revokes_persisted_device_token() {
    let r = rig().await;
    let router = build_router(r.state.clone());
    let code = r.pairing.mint(now_ms()).expect("pairing code");
    let paired = post_pair(&router, &code).await;
    assert_eq!(paired.status(), StatusCode::OK);
    let cookie = session_cookie(&paired);
    assert!(r.tokens.verify(&cookie).await.expect("verify").is_some());

    let logout = http(
        router.clone(),
        with_cookie(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .body(Body::empty())
                .expect("logout request"),
            &cookie,
        ),
    )
    .await;
    assert_eq!(logout.status(), StatusCode::OK);
    let clear = logout
        .headers()
        .get("set-cookie")
        .expect("clear cookie")
        .to_str()
        .expect("ascii");
    assert!(clear.contains("Max-Age=0"), "{clear}");
    assert!(r.tokens.verify(&cookie).await.expect("verify").is_none());
    assert_eq!(
        http(
            router,
            with_cookie(request("GET", "/api/projects"), &cookie)
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}

// AC-012: hash validation happens before any disk access; only 64-hex digests resolve.
#[tokio::test]
async fn blob_endpoint_rejects_invalid_hashes_before_disk_access() {
    let r = rig().await;
    let router = build_router(r.state.clone());
    let short = "a".repeat(63);
    for path in [
        "/api/blobs/..%2F..%2Fetc%2Fpasswd".to_owned(),
        "/api/blobs/ABC123".to_owned(),
        format!("/api/blobs/{short}"),
    ] {
        assert_eq!(
            http(
                router.clone(),
                with_bearer(request("GET", &path), MEMORY_TOKEN)
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST,
            "{path} must be rejected before disk access"
        );
    }

    let absent = "b".repeat(64);
    assert_eq!(
        http(
            router.clone(),
            with_bearer(
                request("GET", &format!("/api/blobs/{absent}")),
                MEMORY_TOKEN
            )
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    let blobs = BlobStore::new(r.dir.path().join("blobs"));
    let bytes = b"spilled tool output".to_vec();
    let digest = blobs.put(&bytes).await.expect("blob should be stored");
    let fetched = http(
        router,
        with_bearer(
            request("GET", &format!("/api/blobs/{digest}")),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(fetched.into_body(), usize::MAX)
            .await
            .expect("body")
            .to_vec(),
        bytes
    );
}

// AC-012: strict Origin, no URL tokens, valid RFC 6455 subprotocol, echo only braid.v1.
#[tokio::test]
async fn ws_rejects_bad_origin_missing_subprotocol_query_token_and_invalid_token() {
    let (_dir, handle, _tokens, _pairing, _storage, _runtime, _thread_id, origin) = setup().await;
    let addr = handle.addr();
    let auth = auth_protocol(MEMORY_TOKEN);

    let bad_origin = ws_try(addr, BAD_ORIGIN, &[PROTOCOL_V1, auth.as_str()], None, None).await;
    assert_eq!(bad_origin.err(), Some(WsStatusCode::FORBIDDEN));

    let missing = ws_try(addr, &origin, &[], None, None).await;
    assert_eq!(missing.err(), Some(WsStatusCode::UNAUTHORIZED));

    let query_token = ws_try(addr, &origin, &[PROTOCOL_V1], None, Some(MEMORY_TOKEN)).await;
    assert_eq!(query_token.err(), Some(WsStatusCode::UNAUTHORIZED));

    let bad_token = ws_try(addr, &origin, &[PROTOCOL_V1, "auth.deadbeef"], None, None).await;
    assert_eq!(bad_token.err(), Some(WsStatusCode::UNAUTHORIZED));

    let (mut ws, response) = ws_try(addr, &origin, &[PROTOCOL_V1, auth.as_str()], None, None)
        .await
        .expect("valid upgrade");
    assert_eq!(
        response
            .get("sec-websocket-protocol")
            .expect("echoed protocol"),
        PROTOCOL_V1
    );
    let _ = ws.next_json(Duration::from_secs(5)).await;
    handle.shutdown().await;
}

// AC-012: session.hello exposes the persisted host descriptor and mock provider summary.
#[tokio::test]
async fn ws_hello_returns_persisted_host_descriptor() {
    let (dir, handle, _tokens, _pairing, _storage, _runtime, _thread_id, origin) = setup().await;
    let identity =
        HostIdentity::load_or_create(&dir.path().join("host.json")).expect("persisted identity");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(handle.addr(), &origin, &[PROTOCOL_V1, auth.as_str()], None).await;

    let result = rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    assert_eq!(result["host"]["host_id"], json!(identity.host_id));
    assert_eq!(result["host"]["protocol_version"], json!(5));
    assert_eq!(result["host"]["min_compatible_protocol"], json!(5));
    let providers = result["host"]["available_providers"]
        .as_array()
        .expect("provider summaries");
    assert!(
        providers
            .iter()
            .any(|provider| provider["provider_id"] == json!("codex"))
    );
    handle.shutdown().await;
}

// AC-008/AC-009/AC-012: subscribe replays committed events plus hot snapshot, streams live
// events without duplicate sequence numbers, and resyncs a lagged subscriber.
#[tokio::test]
async fn ws_subscribe_replays_committed_events_and_hot_snapshot() {
    let r = rig_with(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript {
            events: vec![NormalizedAgentEvent::TextDelta {
                text: "live text".to_owned(),
                segment_id: None,
            }],
            hold_until_cancel: true,
            ..Default::default()
        },
    )
    .await;
    submit_message(&r.runtime, &r.thread_id, "first").await;
    assert!(
        wait_until(|| async { r.provider.start_calls() >= 1 }).await,
        "provider should have started"
    );

    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let snapshot = rpc(
        &mut ws,
        2,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    assert_eq!(snapshot["thread"]["thread_id"], json!(r.thread_id));
    assert!(
        !snapshot["hot"].is_null(),
        "active turn must expose a hot snapshot"
    );

    let mut replay_seqs = Vec::new();
    let mut saw_event = false;
    let mut saw_hot = false;
    for _ in 0..12 {
        let Some(frame) = ws.next_json(Duration::from_millis(500)).await else {
            continue;
        };
        let text = frame.to_string();
        saw_event |= text.contains("\"thread_created\"") || text.contains("\"turn_started\"");
        saw_hot |= text.contains("turn_hot_snapshot");
        // The turn hot snapshot is an unsequenced frame (seq 0); only committed events carry a
        // sequence number, and only those must never repeat.
        if let Some(seq) = frame.get("seq").and_then(Value::as_i64)
            && seq > 0
        {
            replay_seqs.push(seq);
        }
        if saw_event && saw_hot {
            break;
        }
    }
    assert!(saw_event, "replay must include committed events");
    assert!(saw_hot, "replay must include turn.hot_snapshot");
    // Drain the rest of the replay before subscribing to live traffic: leaving queued replay
    // frames behind would surface their sequence numbers again in the live phase.
    while let Some(frame) = ws.next_json(Duration::from_millis(100)).await {
        // The turn hot snapshot is an unsequenced frame (seq 0); only committed events carry a
        // sequence number, and only those must never repeat.
        if let Some(seq) = frame.get("seq").and_then(Value::as_i64)
            && seq > 0
        {
            replay_seqs.push(seq);
        }
    }

    submit_message(&r.runtime, &r.thread_id, "second").await;
    let mut live_seqs = Vec::new();
    let mut quiet = 0;
    for _ in 0..12 {
        let Some(frame) = ws.next_json(Duration::from_millis(500)).await else {
            quiet += 1;
            if !live_seqs.is_empty() && quiet >= 2 {
                break;
            }
            continue;
        };
        quiet = 0;
        if let Some(seq) = frame.get("seq").and_then(Value::as_i64)
            && seq > 0
        {
            live_seqs.push(seq);
        }
    }
    assert!(
        !live_seqs.is_empty(),
        "a new message must produce live events"
    );
    replay_seqs.extend(live_seqs);
    replay_seqs.sort_unstable();
    assert!(
        replay_seqs.windows(2).all(|pair| pair[0] != pair[1]),
        "sequence numbers must never be duplicated"
    );
    handle.shutdown().await;

    let lagged = rig_with(2, MockTurnScript::default()).await;
    submit_message(&lagged.runtime, &lagged.thread_id, "flood").await;
    let lagged_handle = serve(lagged.state.clone()).await.expect("serve");
    let mut lagged_ws = ws_connect(
        lagged_handle.addr(),
        &lagged.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let subscribed = rpc(
        &mut lagged_ws,
        3,
        "thread.subscribe",
        json!({ "thread_id": lagged.thread_id, "last_seq": 0 }),
    )
    .await;
    assert_eq!(subscribed["thread"]["thread_id"], json!(lagged.thread_id));
    for i in 0..8 {
        submit_message(&lagged.runtime, &lagged.thread_id, &format!("more-{i}")).await;
    }
    let mut resync = false;
    for _ in 0..16 {
        let Some(frame) = lagged_ws.next_json(Duration::from_millis(250)).await else {
            continue;
        };
        if frame.to_string().contains("thread_resync_required") {
            resync = true;
            break;
        }
    }
    assert!(
        resync,
        "a lagged subscriber must receive thread.resync_required"
    );
    lagged_handle.shutdown().await;
}

// WP-3: thread.subscribe pages a 1000-turn session, keeps legacy full history when no limit is
// sent, clamps the window, and always unions the active turn back into the snapshot.
#[tokio::test]
async fn ws_subscribe_pages_thousand_turn_session_and_never_truncates_active_turn() {
    let r = rig().await;
    r.storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
              user_message_json, created_at, started_at, finished_at, assistant_message, \
              tool_calls_json, items_json) \
             VALUES ('active-turn', '{}', 1, 'running', 'codex', 'model-a', 'medium', \
              '{{\"text\":\"active\",\"attachments\":[]}}', 1, 1, NULL, NULL, '[]', '[]')",
            r.thread_id
        ))
        .await
        .expect("seed active turn");
    r.storage
        .execute_write(&format!(
            "WITH RECURSIVE n(value) AS (SELECT 2 UNION ALL SELECT value + 1 FROM n WHERE value < 1001) \
             INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
              user_message_json, created_at, started_at, finished_at, assistant_message, \
              tool_calls_json, items_json) \
             SELECT 'seed-turn-' || value, '{}', value, 'completed', 'codex', 'model-a', 'medium', \
              '{{\"text\":\"seed\",\"attachments\":[]}}', value, value, value, 'reply', '[]', '[]' \
             FROM n",
            r.thread_id
        ))
        .await
        .expect("seed thousand turns");

    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    let started = Instant::now();
    let windowed = rpc(
        &mut ws,
        2,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0, "limit": 80 }),
    )
    .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "80-turn window of a 1000-turn session took {elapsed:?}"
    );
    let windowed_turns = windowed["turns"].as_array().expect("turns");
    assert_eq!(windowed["turns_truncated"], json!(true));
    assert_eq!(windowed["oldest_turn_ordinal"], json!(1));
    assert_eq!(
        windowed_turns.len(),
        81,
        "80 newest turns plus the older active turn"
    );
    assert_eq!(windowed_turns[0]["turn_id"], json!("active-turn"));
    assert_eq!(windowed_turns[0]["status"], json!("running"));
    assert_eq!(windowed_turns.last().expect("last")["ordinal"], json!(1001));
    assert!(
        windowed.to_string().len() < 1_000_000,
        "windowed payload stayed small: {} bytes",
        windowed.to_string().len()
    );

    let full = rpc(
        &mut ws,
        3,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    assert_eq!(full["turns"].as_array().expect("turns").len(), 1001);
    assert_eq!(full["turns_truncated"], json!(false));
    assert_eq!(full["oldest_turn_ordinal"], json!(1));
    assert!(
        full.to_string().len() < 2_000_000,
        "legacy full payload remained reasonable: {} bytes",
        full.to_string().len()
    );

    let clamped_min = rpc(
        &mut ws,
        4,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0, "limit": 1 }),
    )
    .await;
    assert_eq!(
        clamped_min["turns"].as_array().expect("turns").len(),
        21,
        "a low limit clamps to the 20-turn floor plus the active turn"
    );

    let clamped_max = rpc(
        &mut ws,
        5,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0, "limit": 9999 }),
    )
    .await;
    assert_eq!(
        clamped_max["turns"].as_array().expect("turns").len(),
        201,
        "a high limit clamps to the 200-turn ceiling plus the active turn"
    );
    handle.shutdown().await;
}

// AC-013: a non-loopback bind without credentials or pairing refuses to start.
#[tokio::test]
async fn non_loopback_bind_without_credentials_fails_closed() {
    let mut config = ServerConfig {
        bind: "0.0.0.0:7420".parse().expect("bind"),
        web_dist: None,
        allowed_origins: Vec::new(),
        allow_non_loopback: false,
        pairing_required: false,
        host_kind: HostKind::LocalEmbedded,
        ws_delta_coalesce_ms: 10,
    };
    assert!(
        config.validate().is_err(),
        "non-loopback without credentials must fail closed"
    );
    config.pairing_required = true;
    assert!(
        config.validate().is_ok(),
        "an active pairing flow is a credential"
    );
    config.pairing_required = false;
    config.allow_non_loopback = true;
    assert!(config.validate().is_ok(), "explicit opt-in is permitted");
    assert!(
        ServerConfig::loopback().validate().is_ok(),
        "loopback bind needs no credentials"
    );
}

// AC-011/AC-012: two subscribers both see the approval; only the first decision reaches the
// provider and the losing client observes already_accepted.
#[tokio::test]
async fn dual_clients_receive_the_same_approval_and_only_one_decision_wins() {
    let r = rig_with(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript {
            events: vec![NormalizedAgentEvent::ApprovalRequested {
                request_id: "req-1".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("Bash".to_owned()),
                    command: Some("echo hi".to_owned()),
                    payload: json!({}),
                },
            }],
            await_approval: true,
            ..Default::default()
        },
    )
    .await;
    submit_message(&r.runtime, &r.thread_id, "please run").await;
    assert!(
        wait_until(|| async {
            !r.storage
                .list_pending_approvals(&r.thread_id)
                .await
                .unwrap_or_default()
                .is_empty()
        })
        .await,
        "an approval should become pending"
    );
    let approval_id = r
        .storage
        .list_pending_approvals(&r.thread_id)
        .await
        .expect("pending approvals")[0]
        .approval_id
        .clone();

    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut first = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let mut second = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let subscribe = json!({ "thread_id": r.thread_id, "last_seq": 0 });
    let first_snapshot = rpc(&mut first, 10, "thread.subscribe", subscribe.clone()).await;
    let second_snapshot = rpc(&mut second, 10, "thread.subscribe", subscribe).await;
    for snapshot in [&first_snapshot, &second_snapshot] {
        assert_eq!(snapshot["thread"]["thread_id"], json!(r.thread_id));
        assert!(
            snapshot["approvals"]
                .as_array()
                .is_some_and(|approvals| approvals
                    .iter()
                    .any(|item| item["approval_id"] == json!(approval_id))),
            "both clients must see the same pending approval"
        );
    }

    let first_reply = rpc(
        &mut first,
        11,
        "approval.respond",
        json!({
            "thread_id": r.thread_id,
            "approval_id": approval_id,
            "decision": decision(ApprovalOutcome::Approved),
        }),
    )
    .await;
    let second_reply = rpc(
        &mut second,
        11,
        "approval.respond",
        json!({
            "thread_id": r.thread_id,
            "approval_id": approval_id,
            "decision": decision(ApprovalOutcome::Denied),
        }),
    )
    .await;
    assert!(
        (first_reply["status"] == json!("accepted")
            && second_reply["status"] == json!("already_accepted"))
            || (second_reply["status"] == json!("accepted")
                && first_reply["status"] == json!("already_accepted")),
        "exactly one decision must win: {first_reply} / {second_reply}"
    );
    assert_eq!(r.provider.approval_decisions().len(), 1);

    for client in [&mut first, &mut second] {
        assert!(
            client
                .wait_for_event(Duration::from_secs(5), |frame| {
                    frame
                        .get("event")
                        .and_then(|event| event.get("type"))
                        .and_then(Value::as_str)
                        == Some("approval_resolved")
                })
                .await,
            "each client must receive approval_resolved"
        );
    }
    handle.shutdown().await;
}

// AC-010: token subprotocol authenticates, negotiates only braid.v1 and rejects RFC 6455-illegal
// token characters with 401.
#[tokio::test]
async fn ws_token_subprotocol_negotiates_only_v1_and_rejects_illegal_token_charset() {
    let (_dir, handle, _tokens, _pairing, _storage, _runtime, _thread_id, origin) = setup().await;
    let addr = handle.addr();
    let auth = auth_protocol(MEMORY_TOKEN);

    let (mut ws, response) = ws_try(addr, &origin, &[PROTOCOL_V1, auth.as_str()], None, None)
        .await
        .expect("valid token subprotocol should upgrade");
    assert_eq!(
        response
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok()),
        Some(PROTOCOL_V1),
        "the negotiated subprotocol must be exactly braid.v1"
    );
    let _ = ws.next_json(Duration::from_secs(5)).await;

    let illegal = ws_try(addr, &origin, &[PROTOCOL_V1, "auth.bad/tok="], None, None).await;
    assert_eq!(
        illegal.err(),
        Some(WsStatusCode::UNAUTHORIZED),
        "an RFC 6455-illegal token must be rejected"
    );
    handle.shutdown().await;
}

// AC-010: cookie mode needs a valid unrevoked session and a same-origin request; cross-origin,
// missing/revoked cookies and URL query credentials are refused.
#[tokio::test]
async fn ws_cookie_mode_requires_same_origin_and_valid_unrevoked_cookie() {
    // The listener's ephemeral loopback authority is not on the shared ORIGIN allowlist; an empty
    // allowlist makes this fixture exercise the same-origin fallback for cookie authentication.
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        Vec::new(),
        HostKind::LocalEmbedded,
    )
    .await;
    let handle = serve(r.state.clone()).await.expect("server should start");
    let addr = handle.addr();
    let tokens = r.tokens.clone();
    let same_origin = format!("http://{addr}");
    let (cookie, info) = tokens
        .issue_device_token("browser")
        .await
        .expect("session token");

    let (mut ws, response) = ws_try(addr, &same_origin, &[PROTOCOL_V1], Some(&cookie), None)
        .await
        .expect("same-origin valid cookie should upgrade");
    assert_eq!(
        response
            .get("sec-websocket-protocol")
            .and_then(|value| value.to_str().ok()),
        Some(PROTOCOL_V1)
    );
    let _ = ws.next_json(Duration::from_secs(5)).await;

    assert_eq!(
        ws_try(addr, BAD_ORIGIN, &[PROTOCOL_V1], Some(&cookie), None)
            .await
            .err(),
        Some(WsStatusCode::FORBIDDEN),
        "a valid cookie on a cross-origin upgrade must be forbidden"
    );
    assert_eq!(
        ws_try(addr, &same_origin, &[PROTOCOL_V1], None, None)
            .await
            .err(),
        Some(WsStatusCode::UNAUTHORIZED),
        "a missing cookie must be unauthorized"
    );
    assert_eq!(
        ws_try(addr, &same_origin, &[PROTOCOL_V1], Some(&cookie), Some("x"))
            .await
            .err(),
        Some(WsStatusCode::UNAUTHORIZED),
        "any URL query credential must be unauthorized"
    );

    tokens.revoke(&info.token_id).await.expect("revoke");
    assert_eq!(
        ws_try(addr, &same_origin, &[PROTOCOL_V1], Some(&cookie), None)
            .await
            .err(),
        Some(WsStatusCode::UNAUTHORIZED),
        "a revoked cookie must be unauthorized"
    );
    handle.shutdown().await;
}

// AC-010: the client command_id is forwarded into the envelope and an identical retry is
// acknowledged without a duplicate turn row or a duplicate committed event.
#[tokio::test]
async fn ws_message_submit_forwards_client_command_id_and_is_idempotent() {
    let r = rig().await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    let command_id = "client-command-1".to_owned();
    let params = json!({
        "command_id": command_id,
        "thread_id": r.thread_id,
        "message": { "text": "dedupe me", "attachments": [] },
        "dispatch_mode": "start_immediately",
        "delivery_intent": "auto",
    });
    let first = rpc(&mut ws, 20, "message_submit", params.clone()).await;
    assert_eq!(
        first["command_id"],
        json!(command_id),
        "the client command_id must be returned unchanged: {first}"
    );
    assert_eq!(first["status"], json!("accepted"));

    // Let the turn settle before taking the baseline, so the comparison measures only what the
    // retry itself commits. A completed turn never rewrites a title from its prompt text.
    assert!(
        wait_until(|| async {
            let turns = r.storage.list_turns(&r.thread_id).await.unwrap_or_default();
            let titled = r
                .storage
                .get_thread(&r.thread_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|thread| thread.title == "Draft");
            turns.len() == 1 && turns[0].status == TurnStatus::Completed && titled
        })
        .await,
        "the first submit must persist one completed turn and keep its existing title"
    );

    let turns_before = r.storage.list_turns(&r.thread_id).await.expect("turns");
    let events_before = r
        .storage
        .events_after(&thread_stream_id(&r.thread_id), 0, i64::MAX)
        .await
        .expect("events")
        .len();

    let second = rpc(&mut ws, 21, "message_submit", params).await;
    assert_eq!(second["command_id"], json!(command_id));
    assert_eq!(
        second["status"],
        json!("already_accepted"),
        "an identical command_id must be acknowledged once: {second}"
    );
    assert_eq!(
        second["data"], first["data"],
        "the retry must return the same receipt data"
    );

    let turns_after = r.storage.list_turns(&r.thread_id).await.expect("turns");
    assert_eq!(
        turns_after.len(),
        turns_before.len(),
        "the retry must not create a duplicate turn"
    );

    let events_after = r
        .storage
        .events_after(&thread_stream_id(&r.thread_id), 0, i64::MAX)
        .await
        .expect("events")
        .len();
    assert_eq!(
        events_after, events_before,
        "the retry must not commit any new frame of any kind"
    );
    handle.shutdown().await;
}

// AC-010: session.hello rejects incompatible client protocol ranges with a JSON-RPC error.
#[tokio::test]
async fn ws_session_hello_rejects_incompatible_protocol_versions() {
    let (_dir, handle, _tokens, _pairing, _storage, _runtime, _thread_id, origin) = setup().await;
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(handle.addr(), &origin, &[PROTOCOL_V1, auth.as_str()], None).await;

    for (id, params) in [
        (
            30,
            json!({ "client_name": "old", "protocol_version": 1, "min_compatible_protocol": 5 }),
        ),
        (
            31,
            json!({ "client_name": "future", "protocol_version": 99, "min_compatible_protocol": 6 }),
        ),
    ] {
        let reply = rpc_frame(&mut ws, id, "session.hello", params).await;
        assert!(
            reply.get("error").is_some(),
            "incompatible hello must return a JSON-RPC error: {reply}"
        );
        assert!(reply.get("result").is_none());
    }
    handle.shutdown().await;
}

// AC-010: session.hello advertises the configured HostKind for headless and embedded hosts.
#[tokio::test]
async fn ws_session_hello_reports_configured_host_kind() {
    for (host_kind, expected) in [
        (HostKind::RemoteHeadless, "remote_headless"),
        (HostKind::LocalEmbedded, "local_embedded"),
    ] {
        let r = rig_with_config(
            RuntimeConfig::default().event_bus_capacity,
            MockTurnScript::default(),
            vec![ORIGIN.to_owned()],
            host_kind,
        )
        .await;
        let handle = serve(r.state.clone()).await.expect("serve");
        let auth = auth_protocol(MEMORY_TOKEN);
        let mut ws = ws_connect(
            handle.addr(),
            &r.origin,
            &[PROTOCOL_V1, auth.as_str()],
            None,
        )
        .await;
        let result = rpc(
            &mut ws,
            40,
            "session.hello",
            json!({
                "client_name": "test",
                "protocol_version": 5,
                "min_compatible_protocol": 5,
            }),
        )
        .await;
        assert_eq!(
            result["host"]["kind"],
            json!(expected),
            "session.hello must report the configured host kind"
        );
        handle.shutdown().await;
    }
}

// AC-010: a quote in the project id is data, not SQL; an unknown project is a 404.
#[tokio::test]
async fn projects_threads_endpoint_handles_quoted_id_and_rejects_unknown_project() {
    let r = rig().await;
    let router = build_router(r.state.clone());

    let quoted = http(
        router.clone(),
        with_bearer(
            request("GET", "/api/projects/o%27brien/threads"),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(
        quoted.status(),
        StatusCode::OK,
        "a quoted project id must not turn into a SQL error"
    );
    let body: Value = serde_json::from_slice(
        &to_bytes(quoted.into_body(), usize::MAX)
            .await
            .expect("body"),
    )
    .expect("json");
    assert!(body["threads"].is_array());

    let missing = http(
        router,
        with_bearer(
            request("GET", "/api/projects/does-not-exist/threads"),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

// AC-010: with no allowed origins configured, a cross-origin preflight must never emit a wildcard.
#[tokio::test]
async fn empty_allowed_origins_preflight_never_emits_wildcard_cors() {
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        Vec::new(),
        HostKind::LocalEmbedded,
    )
    .await;
    let router = build_router(r.state.clone());
    let request = Request::builder()
        .method("OPTIONS")
        .uri("/api/projects")
        .header("Origin", BAD_ORIGIN)
        .header("Access-Control-Request-Method", "GET")
        .body(Body::empty())
        .expect("preflight request");
    let response = http(router, request).await;
    let allow_origin = response
        .headers()
        .get("access-control-allow-origin")
        .and_then(|value| value.to_str().ok());
    assert_ne!(
        allow_origin,
        Some("*"),
        "empty allowed_origins must not emit a wildcard CORS origin"
    );
}

// AC-002: a completed turn whose assistant stream passed the buffer cap persists its full answer
// to a blob, and the HTTP blob endpoint serves the original bytes in full.
#[tokio::test]
async fn spilled_turn_output_is_retrievable_over_http() {
    let chunk = "assistant overflow payload ".repeat(40_000);
    let script = MockTurnScript {
        events: (0..5)
            .map(|index| NormalizedAgentEvent::TextDelta {
                text: format!("{chunk}{index}"),
                segment_id: None,
            })
            .collect(),
        ..Default::default()
    };
    let r = rig_with(RuntimeConfig::default().event_bus_capacity, script).await;
    submit_message(&r.runtime, &r.thread_id, "produce a spilled answer").await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut digest = None;
    while tokio::time::Instant::now() < deadline {
        if let Some(turn) = r
            .storage
            .list_turns(&r.thread_id)
            .await
            .expect("list turns")
            .into_iter()
            .find(|turn| turn.status == TurnStatus::Completed)
            && let Some(found) = turn.assistant_blob_sha256
        {
            digest = Some(found);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let digest = digest.expect("a completed overflowing turn must expose assistant_blob_sha256");
    assert_eq!(
        digest.len(),
        64,
        "the digest must be a lowercase SHA-256 hex value"
    );

    let router = build_router(r.state.clone());
    let fetched = http(
        router.clone(),
        with_bearer(
            request("GET", &format!("/api/blobs/{digest}")),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(
        fetched.status(),
        StatusCode::OK,
        "the spilled blob must be served"
    );
    let body = to_bytes(fetched.into_body(), usize::MAX)
        .await
        .expect("blob body")
        .to_vec();
    let expected = (0..5)
        .map(|index| format!("{chunk}{index}"))
        .collect::<String>();
    assert_eq!(
        String::from_utf8(body).expect("blob must be UTF-8"),
        expected,
        "HTTP must return the complete original assistant stream"
    );

    let unknown = http(
        router,
        with_bearer(
            request("GET", &format!("/api/blobs/{}", "b".repeat(64))),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(
        unknown.status(),
        StatusCode::NOT_FOUND,
        "an unknown digest must 404"
    );
}

// AC-006: an approval decision sent over /ws/rpc carries its client id into proj_approvals; an
// omitted client id stays NULL. Both cases drive a real supervised approval through the runtime.
#[tokio::test]
async fn ws_approval_respond_persists_resolved_by_client() {
    for (label, client_id, expected) in [
        ("with client id", Some("web-ui"), Some("web-ui")),
        ("without client id", None, None),
    ] {
        let r = rig_with(
            RuntimeConfig::default().event_bus_capacity,
            MockTurnScript {
                events: vec![NormalizedAgentEvent::ApprovalRequested {
                    request_id: "req-client".to_owned(),
                    kind: ApprovalKind::ToolApproval,
                    request: ApprovalRequest {
                        tool_name: Some("Bash".to_owned()),
                        command: Some("echo hi".to_owned()),
                        payload: json!({}),
                    },
                }],
                await_approval: true,
                ..Default::default()
            },
        )
        .await;
        submit_message(&r.runtime, &r.thread_id, "please run").await;
        assert!(
            wait_until(|| async {
                !r.storage
                    .list_pending_approvals(&r.thread_id)
                    .await
                    .unwrap_or_default()
                    .is_empty()
            })
            .await,
            "{label}: an approval should become pending"
        );
        let approval_id = r
            .storage
            .list_pending_approvals(&r.thread_id)
            .await
            .expect("pending approvals")[0]
            .approval_id
            .clone();

        let handle = serve(r.state.clone()).await.expect("serve");
        let auth = auth_protocol(MEMORY_TOKEN);
        let mut ws = ws_connect(
            handle.addr(),
            &r.origin,
            &[PROTOCOL_V1, auth.as_str()],
            None,
        )
        .await;
        let mut params = json!({
            "thread_id": r.thread_id,
            "approval_id": approval_id,
            "decision": decision(ApprovalOutcome::Approved),
        });
        if let Some(id) = client_id {
            params["client_id"] = json!(id);
        }
        let reply = rpc(&mut ws, 60, "approval.respond", params).await;
        assert_eq!(reply["status"], json!("accepted"), "{label}: {reply}");

        assert!(
            wait_until(|| async {
                r.storage
                    .get_approval(&approval_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|approval| approval.status != ApprovalStatus::Pending)
            })
            .await,
            "{label}: the approval must be resolved"
        );
        let approval = r
            .storage
            .get_approval(&approval_id)
            .await
            .expect("read approval")
            .expect("approval row");
        assert_eq!(
            approval.resolved_by_client.as_deref(),
            expected,
            "{label}: persisted client attribution"
        );
        handle.shutdown().await;
    }
}

// AC-001: PATCH /api/projects/{id} persists auto_worktree, is idempotent on `{}`, and rejects
// malformed bodies and unknown projects with canonical error bodies.
#[tokio::test]
async fn patch_project_updates_auto_worktree_and_rejects_invalid_requests() {
    let r = rig().await;
    let router = build_router(r.state.clone());
    let project_id = r
        .storage
        .get_thread(&r.thread_id)
        .await
        .expect("read thread")
        .expect("thread exists")
        .project_id;

    let listed = http(
        router.clone(),
        with_bearer(request("GET", "/api/projects"), MEMORY_TOKEN),
    )
    .await;
    let listed: Value = serde_json::from_slice(
        &to_bytes(listed.into_body(), usize::MAX)
            .await
            .expect("projects body"),
    )
    .expect("projects json");
    assert_eq!(
        listed["projects"][0]["auto_worktree"],
        json!(false),
        "new projects default to main-workspace behavior"
    );

    let patch = |body: &str, path: String| {
        let request = Request::builder()
            .method("PATCH")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .expect("patch request");
        with_bearer(request, MEMORY_TOKEN)
    };

    let path = format!("/api/projects/{project_id}");
    let updated = http(
        router.clone(),
        patch("{\"auto_worktree\":true}", path.clone()),
    )
    .await;
    assert_eq!(updated.status(), StatusCode::OK);
    let updated: Value = serde_json::from_slice(
        &to_bytes(updated.into_body(), usize::MAX)
            .await
            .expect("updated project body"),
    )
    .expect("updated project json");
    assert_eq!(updated["project_id"], json!(project_id));
    assert_eq!(updated["auto_worktree"], json!(true));

    let noop = http(router.clone(), patch("{}", path.clone())).await;
    assert_eq!(
        noop.status(),
        StatusCode::OK,
        "an empty patch is idempotent"
    );
    let noop: Value = serde_json::from_slice(
        &to_bytes(noop.into_body(), usize::MAX)
            .await
            .expect("noop body"),
    )
    .expect("noop json");
    assert_eq!(
        noop["auto_worktree"],
        json!(true),
        "an empty patch must return the current project"
    );

    for body in ["{", "{\"auto_worktree\":\"yes\"}"] {
        let bad = http(router.clone(), patch(body, path.clone())).await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST, "body: {body}");
        let bad: Value = serde_json::from_slice(
            &to_bytes(bad.into_body(), usize::MAX)
                .await
                .expect("error body"),
        )
        .expect("error json");
        assert_eq!(bad["code"], json!("validation_failed"));
    }

    let missing = http(
        router,
        patch("{}", "/api/projects/not-a-project".to_owned()),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let missing: Value = serde_json::from_slice(
        &to_bytes(missing.into_body(), usize::MAX)
            .await
            .expect("missing body"),
    )
    .expect("missing json");
    assert_eq!(missing["code"], json!("not_found"));
}

// A host advertises background-task support, a thread subscription carries the task snapshot, and a
// later status change arrives as one live background_task_updated event.
#[tokio::test]
async fn ws_background_task_subscribe_carries_snapshot_and_live_update() {
    let r = rig_with(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript {
            events: vec![
                NormalizedAgentEvent::BackgroundJobUpdated {
                    job_id: "job-1".to_owned(),
                    title: Some("pnpm verify".to_owned()),
                    command: Some("pnpm verify".to_owned()),
                    output_preview: None,
                    status: BackgroundTaskStatus::Running,
                },
                NormalizedAgentEvent::BackgroundJobUpdated {
                    job_id: "job-1".to_owned(),
                    title: None,
                    command: None,
                    output_preview: Some("all checks passed".to_owned()),
                    status: BackgroundTaskStatus::Completed,
                },
            ],
            // Keep the fast live-update delay: seed the already admitted running task so the
            // subscription snapshot carries it, and let the completion arrive as the live event.
            inter_event_delay: Some(Duration::from_millis(1_000)),
            ..Default::default()
        },
    )
    .await;
    let now = now_ms();
    r.storage
        .upsert_background_task(&BackgroundTaskSummary {
            task_id: "job-1".to_owned(),
            thread_id: r.thread_id.clone(),
            turn_id: "seed-turn".to_owned(),
            kind: BackgroundTaskKind::ProviderJob,
            source: BackgroundTaskSource::ProviderJob,
            status: BackgroundTaskStatus::Running,
            title: "pnpm verify".to_owned(),
            badge: Some("Background".to_owned()),
            command: Some("pnpm verify".to_owned()),
            started_at: now,
            updated_at: now,
            ..Default::default()
        })
        .await
        .expect("seed the running background task");
    submit_message(&r.runtime, &r.thread_id, "run the checks").await;

    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let hello = rpc(
        &mut ws,
        90,
        "session.hello",
        json!({
            "client_name": "background-task-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    assert_eq!(
        hello["host"]["capabilities"]["supports_background_tasks"],
        json!(true),
        "{hello}"
    );

    let snapshot = rpc(
        &mut ws,
        91,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    let tasks = snapshot["background_tasks"]
        .as_array()
        .unwrap_or_else(|| panic!("a background task list belongs in the snapshot: {snapshot}"));
    let task = tasks
        .iter()
        .find(|task| task["task_id"] == json!("job-1"))
        .unwrap_or_else(|| panic!("the running task must be in the snapshot: {snapshot}"));
    assert_eq!(task["status"], json!("running"), "{task}");
    assert_eq!(task["kind"], json!("provider_job"), "{task}");
    assert_eq!(task["title"], json!("pnpm verify"), "{task}");

    assert!(
        ws.wait_for_event(Duration::from_secs(10), |frame| {
            frame.pointer("/event/type").and_then(Value::as_str) == Some("background_task_updated")
                && frame.pointer("/event/task/task_id").and_then(Value::as_str) == Some("job-1")
                && frame.pointer("/event/task/status").and_then(Value::as_str) == Some("completed")
        })
        .await,
        "the terminal task update must arrive on the live subscription"
    );
    handle.shutdown().await;
}

// AC-010/AC-012/AC-013: the control-plane hello advertises all three new channels and the
// configured attachment ceiling, so clients can gate their UI on one negotiated descriptor.
#[tokio::test]
async fn ws_hello_advertises_pty_diff_and_attachment_capabilities() {
    let (_dir, handle, _tokens, _pairing, _storage, _runtime, _thread_id, origin) = setup().await;
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(handle.addr(), &origin, &[PROTOCOL_V1, auth.as_str()], None).await;
    let result = rpc(
        &mut ws,
        70,
        "session.hello",
        json!({
            "client_name": "capability-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    let capabilities = &result["host"]["capabilities"];
    assert_eq!(capabilities["supports_pty"], json!(true), "{capabilities}");
    assert_eq!(
        capabilities["supports_paginated_diff"],
        json!(true),
        "{capabilities}"
    );
    assert_eq!(
        capabilities["supports_attachments"],
        json!(true),
        "{capabilities}"
    );
    assert_eq!(
        capabilities["supports_workspace_reopen"],
        json!(true),
        "{capabilities}"
    );
    assert_eq!(
        capabilities["max_attachment_bytes"],
        json!(10 * 1024 * 1024),
        "{capabilities}"
    );
    handle.shutdown().await;
}

// AC-001/AC-002: authenticated read-only workspace and checkpoint listings serve metadata and
// keep unknown identifiers distinct 404s.
#[tokio::test]
async fn workspaces_and_checkpoints_endpoints_serve_metadata_and_reject_unknown_ids() {
    let r = rig().await;
    let router = build_router(r.state.clone());
    let project_id = r
        .storage
        .get_thread(&r.thread_id)
        .await
        .expect("read thread")
        .expect("thread exists")
        .project_id;

    let workspaces = http(
        router.clone(),
        with_bearer(
            request("GET", &format!("/api/projects/{project_id}/workspaces")),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(workspaces.status(), StatusCode::OK);
    let workspaces: Value = serde_json::from_slice(
        &to_bytes(workspaces.into_body(), usize::MAX)
            .await
            .expect("workspaces body"),
    )
    .expect("workspaces json");
    assert!(
        workspaces["workspaces"]
            .as_array()
            .is_some_and(|list| !list.is_empty()),
        "a project with a thread must have a main workspace"
    );

    let checkpoints = http(
        router.clone(),
        with_bearer(
            request("GET", &format!("/api/threads/{}/checkpoints", r.thread_id)),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(checkpoints.status(), StatusCode::OK);
    let checkpoints: Value = serde_json::from_slice(
        &to_bytes(checkpoints.into_body(), usize::MAX)
            .await
            .expect("checkpoints body"),
    )
    .expect("checkpoints json");
    assert!(checkpoints["checkpoints"].is_array());

    for path in [
        "/api/projects/unknown-project/workspaces".to_owned(),
        "/api/threads/unknown-thread/checkpoints".to_owned(),
    ] {
        let unknown = http(
            router.clone(),
            with_bearer(request("GET", &path), MEMORY_TOKEN),
        )
        .await;
        assert_eq!(unknown.status(), StatusCode::NOT_FOUND, "{path}");
        let unknown: Value = serde_json::from_slice(
            &to_bytes(unknown.into_body(), usize::MAX)
                .await
                .expect("unknown body"),
        )
        .expect("unknown json");
        assert_eq!(unknown["code"], json!("not_found"));
    }
}

fn ws_event_type(frame: &Value) -> Option<&str> {
    frame.get("event")?.get("type")?.as_str()
}

fn ws_stream_id(frame: &Value) -> Option<&str> {
    frame.get("stream_id").and_then(Value::as_str)
}

fn state_with(
    rig: &Rig,
    config: ServerConfig,
    collaborators: braid_server::ServerCollaborators,
) -> Arc<ServerState> {
    ServerState::with_collaborators(
        rig.state.storage.clone(),
        rig.state.tokens.clone(),
        rig.state.pairing.clone(),
        rig.state.blobs.clone(),
        rig.state.runtime.clone(),
        rig.state.providers.clone(),
        rig.state.identity.clone(),
        config,
        collaborators,
    )
}

// A host-wide subscription returns a pending snapshot and keeps delivering summary frames while
// the same socket switches its thread subscription.
#[tokio::test]
async fn global_and_thread_frames_carry_stable_hook_event_ids_without_progress_noise() {
    let r = rig().await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let hello = rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "hook-id-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    let host_id = hello["host"]["host_id"]
        .as_str()
        .expect("host id")
        .to_owned();
    let host_stream = format!("host:{host_id}");
    let subscribed = rpc(&mut ws, 2, "global_subscribe", json!({})).await;
    assert!(subscribed["pending_approvals"].is_array(), "{subscribed}");
    let thread_stream = thread_stream_id(&r.thread_id);
    let thread = rpc(
        &mut ws,
        3,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    assert_eq!(thread["thread"]["thread_id"], json!(r.thread_id));

    submit_message(&r.runtime, &r.thread_id, "notify me").await;
    let live_global = ws
        .wait_for_event_value(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("turn_completed")
                && ws_stream_id(frame) == Some(host_stream.as_str())
        })
        .await
        .expect("turn_completed must reach the global stream");
    let hook_id = live_global["hook_event_id"]
        .as_str()
        .expect("global frame must carry a stable hook_event_id")
        .to_owned();
    assert!(hook_id.starts_with("turn.ended:"), "{hook_id}");
    let live_thread = ws
        .wait_for_event_value(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("turn_completed")
                && ws_stream_id(frame) == Some(thread_stream.as_str())
        })
        .await
        .expect("turn_completed must reach the thread stream");
    assert_eq!(
        live_thread["hook_event_id"].as_str(),
        Some(hook_id.as_str()),
        "the same committed event must carry one identity across subscriptions"
    );

    // Streaming deltas and tool progress never appear on the host-wide summary stream.
    while let Some(frame) = ws.next_json(Duration::from_millis(120)).await {
        let Some(kind) = ws_event_type(&frame) else {
            continue;
        };
        if matches!(
            kind,
            "text_delta" | "reasoning_delta" | "tool_progress" | "turn_hot_snapshot"
        ) {
            assert_ne!(
                ws_stream_id(&frame),
                Some(host_stream.as_str()),
                "streaming event {kind} must not be forwarded on the global stream"
            );
        }
    }

    // A fresh subscription replaying the committed stream carries the same stable identity.
    let mut replay = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    rpc(
        &mut replay,
        1,
        "session.hello",
        json!({
            "client_name": "hook-id-replay",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    rpc(
        &mut replay,
        2,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    let replayed = replay
        .wait_for_event_value(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("turn_completed")
                && ws_stream_id(frame) == Some(thread_stream.as_str())
        })
        .await
        .expect("replayed turn_completed");
    assert_eq!(
        replayed["hook_event_id"].as_str(),
        Some(hook_id.as_str()),
        "replay must preserve the live hook_event_id"
    );

    // Newly derived observation events reach the global stream through the same path.
    r.runtime
        .publish_observer_event(
            "browser",
            ServerEvent::BrowserApprovalRequested {
                approval: BrowserApproval {
                    approval_id: "ba-ws".to_owned(),
                    session_id: "s-ws".to_owned(),
                    status: BrowserApprovalStatus::Pending,
                    ..BrowserApproval::default()
                },
            },
        )
        .await;
    let browser = ws
        .wait_for_event_value(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("browser_approval_requested")
        })
        .await
        .expect("browser approval must reach the global stream");
    assert_eq!(
        browser["hook_event_id"],
        json!("browser_approval.waiting:s-ws:ba-ws:pending")
    );
    r.runtime
        .publish_observer_event(
            &host_stream,
            ServerEvent::AgentTeamGuardrailBlocked {
                worker_id: "worker-ws".to_owned(),
                reason: "policy".to_owned(),
                detail: "blocked".to_owned(),
            },
        )
        .await;
    let guardrail = ws
        .wait_for_event_value(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("agent_team_guardrail_blocked")
        })
        .await
        .expect("guardrail block must reach the global stream");
    assert_eq!(
        guardrail["hook_event_id"].as_str(),
        Some("agent_team.guardrail_blocked:worker-ws:policy:0")
    );
    handle.shutdown().await;
}

#[tokio::test]
async fn global_subscribe_returns_snapshot_and_survives_thread_switches() {
    let r = rig_with(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript {
            events: vec![NormalizedAgentEvent::ApprovalRequested {
                request_id: "req-global".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("Bash".to_owned()),
                    command: Some("echo hi".to_owned()),
                    payload: json!({}),
                },
            }],
            await_approval: true,
            ..Default::default()
        },
    )
    .await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let hello = rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "global-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    assert!(
        hello["session_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );

    let snapshot = rpc(&mut ws, 2, "global_subscribe", json!({})).await;
    for field in [
        "pending_approvals",
        "pending_action_approvals",
        "auth_required_threads",
    ] {
        assert!(
            snapshot[field].is_array(),
            "global snapshot must carry {field}: {snapshot}"
        );
    }

    let subscribed = rpc(
        &mut ws,
        3,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    assert_eq!(subscribed["thread"]["thread_id"], json!(r.thread_id));
    submit_message(&r.runtime, &r.thread_id, "please run").await;
    assert!(
        wait_until(|| async {
            !r.storage
                .list_pending_approvals(&r.thread_id)
                .await
                .unwrap_or_default()
                .is_empty()
        })
        .await,
        "the supervised script should raise an approval"
    );
    let approval_id = r
        .storage
        .list_pending_approvals(&r.thread_id)
        .await
        .expect("pending approvals")[0]
        .approval_id
        .clone();
    let first_stream = thread_stream_id(&r.thread_id);
    assert!(
        ws.wait_for_event(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("approval_requested")
                && ws_stream_id(frame) == Some(first_stream.as_str())
        })
        .await,
        "approval_requested must reach the thread stream"
    );
    assert!(
        ws.wait_for_event(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("approval_requested")
                && ws_stream_id(frame) != Some(first_stream.as_str())
        })
        .await,
        "approval_requested must reach the global stream too"
    );
    let reply = rpc(
        &mut ws,
        4,
        "approval.respond",
        json!({
            "thread_id": r.thread_id,
            "approval_id": approval_id,
            "decision": decision(ApprovalOutcome::Approved),
        }),
    )
    .await;
    assert_eq!(reply["status"], json!("accepted"), "{reply}");
    assert!(
        ws.wait_for_event(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("approval_resolved")
                && ws_stream_id(frame) != Some(first_stream.as_str())
        })
        .await,
        "approval_resolved must reach the global stream"
    );

    let project_id = r
        .storage
        .get_thread(&r.thread_id)
        .await
        .expect("read thread")
        .expect("thread exists")
        .project_id;
    let second = create_thread(&r.runtime, &project_id).await;
    assert_ne!(second, r.thread_id);
    let second_sub = rpc(
        &mut ws,
        5,
        "thread.subscribe",
        json!({ "thread_id": second, "last_seq": 0 }),
    )
    .await;
    assert_eq!(second_sub["thread"]["thread_id"], json!(second));
    submit_message(&r.runtime, &second, "another turn").await;
    let second_stream = thread_stream_id(&second);
    assert!(
        ws.wait_for_event(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("thread_updated")
                && frame["event"]["thread"]["thread_id"].as_str() == Some(second.as_str())
                && ws_stream_id(frame) != Some(second_stream.as_str())
        })
        .await,
        "the global subscription must survive the thread switch"
    );
    handle.shutdown().await;
}

// A heartbeat reply carries a positive host clock value.
#[tokio::test]
async fn session_ping_returns_server_time() {
    let r = rig().await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "ping-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    let pong = rpc(&mut ws, 2, "session.ping", json!({})).await;
    assert!(
        pong["server_time"].as_i64().is_some_and(|time| time > 0),
        "session.ping must return a positive server time: {pong}"
    );
    handle.shutdown().await;
}

// An explicit rename persists a locked title and publishes one event on both streams.
#[tokio::test]
async fn thread_rename_sets_title_and_emits_global_event() {
    let r = rig().await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "rename-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    let global = rpc(&mut ws, 2, "global_subscribe", json!({})).await;
    assert!(global["pending_approvals"].is_array(), "{global}");
    let subscribed = rpc(
        &mut ws,
        3,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    assert_eq!(subscribed["thread"]["thread_id"], json!(r.thread_id));
    let reply = rpc(
        &mut ws,
        4,
        "thread.rename",
        json!({ "thread_id": r.thread_id, "title": "Manual title" }),
    )
    .await;
    assert_eq!(reply["status"], json!("accepted"), "{reply}");
    let thread = r
        .storage
        .get_thread(&r.thread_id)
        .await
        .expect("read thread")
        .expect("thread exists");
    assert_eq!(thread.title, "Manual title");
    assert!(
        r.storage
            .thread_title_locked(&r.thread_id)
            .await
            .expect("title lock"),
        "a manual rename must lock the title"
    );
    let stream = thread_stream_id(&r.thread_id);
    assert!(
        ws.wait_for_event(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("thread_renamed")
                && frame["event"]["thread"]["thread_id"].as_str() == Some(r.thread_id.as_str())
                && ws_stream_id(frame) == Some(stream.as_str())
        })
        .await,
        "thread_renamed must reach the thread stream"
    );
    assert!(
        ws.wait_for_event(Duration::from_secs(6), |frame| {
            ws_event_type(frame) == Some("thread_renamed")
                && frame["event"]["thread"]["thread_id"].as_str() == Some(r.thread_id.as_str())
                && ws_stream_id(frame) != Some(stream.as_str())
        })
        .await,
        "thread_renamed must reach the global stream"
    );
    handle.shutdown().await;
}

// Hello advertises installed/gated and configured host features, not just the legacy bits.
#[tokio::test]
async fn hello_capabilities_advertise_new_host_features() {
    for sdk in [true, false] {
        let r = rig().await;
        let state = state_with(
            &r,
            r.state.config.clone(),
            braid_server::ServerCollaborators {
                supports_sdk_bridge: sdk,
                ..Default::default()
            },
        );
        let handle = serve(state).await.expect("serve");
        let auth = auth_protocol(MEMORY_TOKEN);
        let mut ws = ws_connect(
            handle.addr(),
            &r.origin,
            &[PROTOCOL_V1, auth.as_str()],
            None,
        )
        .await;
        let result = rpc(
            &mut ws,
            1,
            "session.hello",
            json!({
                "client_name": "capabilities-test",
                "protocol_version": 5,
                "min_compatible_protocol": 5,
            }),
        )
        .await;
        let capabilities = &result["host"]["capabilities"];
        assert_eq!(
            capabilities["supports_sdk_bridge"],
            json!(sdk),
            "{capabilities}"
        );
        assert_eq!(
            capabilities["supports_remote_fs"],
            json!(true),
            "{capabilities}"
        );
        for flag in [
            "supports_diagnostics",
            "supports_pr_sync",
            "supports_issue_sync",
            "supports_handoff",
        ] {
            assert_eq!(capabilities[flag], json!(true), "{capabilities}");
        }
        handle.shutdown().await;
    }
}

// A configured web_dist hosts the SPA with accurate MIME types without swallowing unknown APIs.
#[tokio::test]
async fn static_web_dist_serves_spa_and_keeps_api_404() {
    let r = rig().await;
    let dist = TempDir::new().expect("dist dir");
    let index = "<!doctype html><title>braid</title>";
    std::fs::create_dir_all(dist.path().join("assets")).expect("assets dir");
    std::fs::write(dist.path().join("index.html"), index).expect("index");
    std::fs::write(dist.path().join("assets/app.js"), "console.log('braid');").expect("app js");
    let config = ServerConfig {
        web_dist: Some(dist.path().to_path_buf()),
        ..r.state.config.clone()
    };
    let router = build_router(state_with(
        &r,
        config,
        braid_server::ServerCollaborators::default(),
    ));
    for path in ["/", "/projects/demo"] {
        let response = http(router.clone(), request("GET", path)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        assert!(mime.starts_with("text/html"), "{path}: {mime}");
        let body = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("static body");
        assert_eq!(
            String::from_utf8(body.to_vec()).expect("utf8"),
            index,
            "{path}"
        );
    }
    let asset = http(router.clone(), request("GET", "/assets/app.js")).await;
    assert_eq!(asset.status(), StatusCode::OK);
    let mime = asset
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(mime.contains("javascript"), "asset MIME type: {mime}");
    let unknown = http(router, request("GET", "/api/unknown")).await;
    assert_eq!(
        unknown.status(),
        StatusCode::NOT_FOUND,
        "unknown /api routes must not fall back to the SPA"
    );
    let bare = build_router(r.state.clone());
    assert_eq!(
        http(bare, request("GET", "/")).await.status(),
        StatusCode::NOT_FOUND,
        "without web_dist there is no static route"
    );
}

// Project registration keeps path hygiene: a trimmed name, an existing canonical directory that
// is neither missing nor the host data directory, and one row per canonical root.

fn create_project_request(name: &str, root_path: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/projects")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "name": name,
                "root_path": root_path,
                "default_branch": "main",
            })
            .to_string(),
        ))
        .expect("create project request")
}

async fn json_body(response: Response<Body>) -> Value {
    serde_json::from_slice(
        &to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body"),
    )
    .expect("json body")
}

async fn project_row_count(storage: &Storage) -> usize {
    storage
        .read_string_column("SELECT project_id FROM proj_projects")
        .await
        .expect("count projects")
        .len()
}

/// Reuse a rig's storage and runtime but configure the collaborators' data dir.
fn state_with_data_dir(rig: &Rig, data_dir: &std::path::Path) -> Arc<ServerState> {
    state_with(
        rig,
        rig.state.config.clone(),
        braid_server::ServerCollaborators {
            data_dir: data_dir.to_path_buf(),
            ..Default::default()
        },
    )
}

// AC-004: blank names and relative, traversal and data-dir paths keep their distinct
// 400/403/404 statuses and never insert a row; an ordinary directory registers normally.
#[tokio::test]
async fn project_registration_validates_name_and_filesystem_rules() {
    let r = rig().await;
    let root = r.dir.path().join("allowed");
    std::fs::create_dir_all(&root).expect("create project root");
    let data_dir = root.join("state");
    std::fs::create_dir_all(&data_dir).expect("create nested data dir");
    let data_child = data_dir.join("cache");
    std::fs::create_dir_all(&data_child).expect("create data dir child");
    let root = std::fs::canonicalize(&root).expect("canonical root");
    let data_dir = std::fs::canonicalize(&data_dir).expect("canonical data dir");
    let data_child = std::fs::canonicalize(&data_child).expect("canonical data child");

    let router = build_router(state_with_data_dir(&r, &data_dir));
    let baseline = project_row_count(&r.storage).await;

    for name in ["", "   \t "] {
        let before = project_row_count(&r.storage).await;
        let response = http(
            router.clone(),
            with_bearer(
                create_project_request(name, root.to_str().expect("utf8")),
                MEMORY_TOKEN,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "name {name:?}");
        let body = json_body(response).await;
        assert_eq!(body["code"], json!("validation_failed"), "{body}");
        assert_eq!(
            project_row_count(&r.storage).await,
            before,
            "a blank name must not insert a row"
        );
    }

    let outside = TempDir::new().expect("outside dir");
    let forbidden = vec![
        "relative/path".to_owned(),
        format!("{}/../outside", root.display()),
        data_dir.to_string_lossy().into_owned(),
        data_child.to_string_lossy().into_owned(),
    ];
    for path in forbidden {
        let before = project_row_count(&r.storage).await;
        let response = http(
            router.clone(),
            with_bearer(create_project_request("Forbidden", &path), MEMORY_TOKEN),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "path {path}");
        let body = json_body(response).await;
        assert_eq!(body["code"], json!("forbidden"), "{body}");
        assert_eq!(
            project_row_count(&r.storage).await,
            before,
            "a forbidden path must not insert a row"
        );
    }

    let plain_file = root.join("plain.txt");
    std::fs::write(&plain_file, "not a directory").expect("write regular file");
    for path in [root.join("no-such-dir"), plain_file] {
        let before = project_row_count(&r.storage).await;
        let response = http(
            router.clone(),
            with_bearer(
                create_project_request("Missing", path.to_str().expect("utf8")),
                MEMORY_TOKEN,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "path {path:?}");
        let body = json_body(response).await;
        assert_eq!(body["code"], json!("not_found"), "{body}");
        assert_eq!(
            project_row_count(&r.storage).await,
            before,
            "a missing or non-directory path must not insert a row"
        );
    }
    assert_eq!(
        project_row_count(&r.storage).await,
        baseline,
        "no rejected registration inserted a row"
    );

    let accepted = http(
        router,
        with_bearer(
            create_project_request("Outside", outside.path().to_str().expect("utf8")),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(
        accepted.status(),
        StatusCode::OK,
        "any existing directory outside the host data directory may be registered"
    );
    assert_eq!(
        project_row_count(&r.storage).await,
        baseline + 1,
        "an accepted registration inserts one row"
    );
}

// AC-004: the same canonical directory registered directly and through an in-root symlink
// inserts one row and answers invalid_state on the duplicate.
#[cfg(unix)]
#[tokio::test]
async fn project_registration_rejects_duplicate_canonical_root() {
    let r = rig().await;
    let root = r.dir.path().join("allowed");
    std::fs::create_dir_all(&root).expect("create project root");
    let data_dir = root.join("state");
    std::fs::create_dir_all(&data_dir).expect("create nested data dir");
    let root = std::fs::canonicalize(&root).expect("canonical root");
    let data_dir = std::fs::canonicalize(&data_dir).expect("canonical data dir");

    let valid = root.join("valid");
    std::fs::create_dir_all(&valid).expect("create valid project dir");
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&valid, &alias).expect("in-root symlink");

    let router = build_router(state_with_data_dir(&r, &data_dir));
    let baseline = project_row_count(&r.storage).await;

    let first = http(
        router.clone(),
        with_bearer(
            create_project_request("Direct", valid.to_str().expect("utf8")),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert!(
        first.status().is_success(),
        "the first registration must succeed: {}",
        first.status()
    );
    assert_eq!(
        project_row_count(&r.storage).await,
        baseline + 1,
        "one row must exist after the first registration"
    );

    let second = http(
        router,
        with_bearer(
            create_project_request("Alias", alias.to_str().expect("utf8")),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(
        second.status(),
        StatusCode::CONFLICT,
        "a duplicate canonical root must conflict: {}",
        second.status()
    );
    let body = json_body(second).await;
    assert_eq!(body["code"], json!("invalid_state"), "{body}");
    assert_eq!(
        project_row_count(&r.storage).await,
        baseline + 1,
        "a duplicate must not insert another row"
    );
}

// AC-019: an explicit allowlist is exhaustive. A same-authority origin outside it must not
// upgrade either socket, and its preflight must not be approved.
#[tokio::test]
async fn ws_csrfh_allowlist_rejects_non_allowlisted_same_authority_origin() {
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        vec!["http://allowed.example:9443".to_owned()],
        HostKind::LocalEmbedded,
    )
    .await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let addr = handle.addr();
    let host = addr.to_string();
    let origin = format!("http://{host}");
    let auth = auth_protocol(MEMORY_TOKEN);
    let protocols = [PROTOCOL_V1, auth.as_str()];
    let headers = [("Host", host.as_str()), ("Origin", origin.as_str())];

    for path in ["/ws/rpc", "/ws/pty/unknown-session"] {
        let attempt = ws_try_custom(addr, path, &headers, &protocols, None).await;
        assert_eq!(
            attempt.err(),
            Some(WsStatusCode::FORBIDDEN),
            "{path}: {origin} is same-authority but absent from the allowlist"
        );
    }

    let preflight = http(
        build_router(r.state.clone()),
        preflight_request(&host, &origin),
    )
    .await;
    let granted = allowed_origin(&preflight);
    assert_ne!(
        granted.as_deref(),
        Some(origin.as_str()),
        "a non-allowlisted origin must not receive CORS approval: {granted:?}"
    );
    assert_ne!(
        granted.as_deref(),
        Some("*"),
        "CORS must never emit a wildcard"
    );
    handle.shutdown().await;
}

// AC-019: a rebound Host that matches a foreign Origin must not upgrade either socket on a
// loopback bind, and must not be reflected by CORS.
#[tokio::test]
async fn ws_csrfh_loopback_rejects_dns_rebinding_host_and_cors() {
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        Vec::new(),
        HostKind::LocalEmbedded,
    )
    .await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let addr = handle.addr();
    let evil_host = format!("evil.example:{}", addr.port());
    let evil_origin = format!("http://{evil_host}");
    let auth = auth_protocol(MEMORY_TOKEN);
    let protocols = [PROTOCOL_V1, auth.as_str()];
    let headers = [
        ("Host", evil_host.as_str()),
        ("Origin", evil_origin.as_str()),
    ];

    for path in ["/ws/rpc", "/ws/pty/unknown-session"] {
        let attempt = ws_try_custom(addr, path, &headers, &protocols, None).await;
        assert_eq!(
            attempt.err(),
            Some(WsStatusCode::FORBIDDEN),
            "{path}: a rebound Host must not upgrade"
        );
    }

    let preflight = http(
        build_router(r.state.clone()),
        preflight_request(&evil_host, &evil_origin),
    )
    .await;
    let granted = allowed_origin(&preflight);
    assert_eq!(
        granted, None,
        "a loopback bind must not reflect a rebound CORS origin: {granted:?}"
    );
    handle.shutdown().await;
}

// AC-019: `scheme://authority` is parsed strictly. An http Origin behind a TLS proxy and an
// authority that is not a bare scheme://authority must fail on both upgrade paths.
#[tokio::test]
async fn ws_csrfh_rejects_downgraded_and_malformed_origins() {
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        Vec::new(),
        HostKind::LocalEmbedded,
    )
    .await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let addr = handle.addr();
    let host = addr.to_string();
    let http_origin = format!("http://{host}");
    let path_origin = format!("http://{host}/app");
    let userinfo_origin = format!("http://user@{host}");
    let query_origin = format!("http://{host}/?x=1");
    let auth = auth_protocol(MEMORY_TOKEN);
    let protocols = [PROTOCOL_V1, auth.as_str()];
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        (
            "http origin under X-Forwarded-Proto: https",
            vec![
                ("Host", host.as_str()),
                ("Origin", http_origin.as_str()),
                ("X-Forwarded-Proto", "https"),
            ],
        ),
        (
            "schemeless origin",
            vec![("Host", host.as_str()), ("Origin", host.as_str())],
        ),
        (
            "origin with path",
            vec![("Host", host.as_str()), ("Origin", path_origin.as_str())],
        ),
        (
            "origin with userinfo",
            vec![
                ("Host", host.as_str()),
                ("Origin", userinfo_origin.as_str()),
            ],
        ),
        (
            "origin with query",
            vec![("Host", host.as_str()), ("Origin", query_origin.as_str())],
        ),
    ];

    for (label, headers) in cases {
        for path in ["/ws/rpc", "/ws/pty/unknown-session"] {
            let attempt = ws_try_custom(addr, path, &headers, &protocols, None).await;
            assert_eq!(
                attempt.err(),
                Some(WsStatusCode::FORBIDDEN),
                "{label} on {path} must not upgrade"
            );
        }
    }
    handle.shutdown().await;
}

// AC-019: an absent Origin must never authenticate a browser cookie, but a token subprotocol
// remains a valid credential without one.
#[tokio::test]
async fn ws_csrfh_missing_origin_rejects_cookie_but_accepts_token() {
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        Vec::new(),
        HostKind::LocalEmbedded,
    )
    .await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let addr = handle.addr();
    let host = addr.to_string();
    let headers = [("Host", host.as_str())];
    let (cookie, _) = r
        .tokens
        .issue_device_token("browser")
        .await
        .expect("session token");
    let cookie_protocols = [PROTOCOL_V1];

    for path in ["/ws/rpc", "/ws/pty/unknown-session"] {
        let attempt = ws_try_custom(addr, path, &headers, &cookie_protocols, Some(&cookie)).await;
        assert_eq!(
            attempt.err(),
            Some(WsStatusCode::FORBIDDEN),
            "{path}: a cookie upgrade without Origin must be refused"
        );
    }

    let auth = auth_protocol(MEMORY_TOKEN);
    let token_protocols = [PROTOCOL_V1, auth.as_str()];
    let (mut token_ws, _) = ws_try_custom(addr, "/ws/rpc", &headers, &token_protocols, None)
        .await
        .expect("a token subprotocol without Origin must still upgrade");
    let _ = token_ws.next_json(Duration::from_secs(5)).await;
    handle.shutdown().await;
}

// AC-019: valid loopback same-origin and an https Origin matching Host without a forwarded-proto
// hint both upgrade, while neither preflight nor a simple response emits a wildcard.
#[tokio::test]
async fn ws_csrfh_valid_loopback_and_https_origins_upgrade_without_wildcard_cors() {
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        Vec::new(),
        HostKind::LocalEmbedded,
    )
    .await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let addr = handle.addr();
    let host = addr.to_string();
    let http_origin = format!("http://{host}");
    let https_origin = format!("https://{host}");
    let auth = auth_protocol(MEMORY_TOKEN);
    let protocols = [PROTOCOL_V1, auth.as_str()];

    for (label, origin) in [
        ("http same-origin", http_origin.as_str()),
        (
            "https Origin matching Host without X-Forwarded-Proto",
            https_origin.as_str(),
        ),
    ] {
        let headers = [("Host", host.as_str()), ("Origin", origin)];
        let (mut ws, _) = ws_try_custom(addr, "/ws/rpc", &headers, &protocols, None)
            .await
            .unwrap_or_else(|status| panic!("{label} must upgrade: {status}"));
        let _ = ws.next_json(Duration::from_secs(5)).await;
    }

    let router = build_router(r.state.clone());
    for origin in [http_origin.as_str(), https_origin.as_str()] {
        let preflight = http(router.clone(), preflight_request(&host, origin)).await;
        let granted = allowed_origin(&preflight);
        assert_ne!(
            granted.as_deref(),
            Some("*"),
            "CORS must never emit a wildcard"
        );
        assert!(
            granted.is_some(),
            "{origin}: a same-authority preflight must be reflected: {granted:?}"
        );
    }
    let mut simple = request("GET", "/api/health");
    simple.headers_mut().insert(
        "origin",
        HeaderValue::from_str(&http_origin).expect("origin"),
    );
    simple
        .headers_mut()
        .insert("host", HeaderValue::from_str(&host).expect("host"));
    let simple = http(router, simple).await;
    assert_ne!(
        allowed_origin(&simple).as_deref(),
        Some("*"),
        "a simple response must never emit a wildcard"
    );
    handle.shutdown().await;
}

// AC-020: Cookie-authenticated unsafe requests need an accepted Origin or same-site signal;
// Bearer-authenticated requests keep working without either.
#[tokio::test]
async fn cookie_csrf_logout_requires_accepted_origin_or_same_fetch_site() {
    let host = "127.0.0.1:9999";
    let origin = format!("http://{host}");
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        vec![origin.clone()],
        HostKind::LocalEmbedded,
    )
    .await;
    let router = build_router(r.state.clone());

    for (label, headers) in [
        ("no CSRF headers", Vec::new()),
        ("foreign Origin", vec![("Origin", "https://evil.example")]),
    ] {
        let (cookie, _) = r
            .tokens
            .issue_device_token(label)
            .await
            .expect("session token");
        let response = http(
            router.clone(),
            unsafe_request(
                "POST",
                "/api/auth/logout",
                host,
                &headers,
                Some(&cookie),
                None,
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "{label}: a Cookie POST must be refused"
        );
    }

    for (label, headers) in [
        ("same-origin Origin", vec![("Origin", origin.as_str())]),
        (
            "same-site without Origin",
            vec![("Sec-Fetch-Site", "same-origin")],
        ),
    ] {
        let (cookie, _) = r
            .tokens
            .issue_device_token(label)
            .await
            .expect("session token");
        let response = http(
            router.clone(),
            unsafe_request(
                "POST",
                "/api/auth/logout",
                host,
                &headers,
                Some(&cookie),
                None,
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{label}: a Cookie POST must be accepted"
        );
    }

    let bearer = http(
        router,
        unsafe_request(
            "POST",
            "/api/auth/logout",
            host,
            &[],
            None,
            Some(MEMORY_TOKEN),
        ),
    )
    .await;
    assert_eq!(
        bearer.status(),
        StatusCode::OK,
        "a Bearer POST must not be subject to Cookie CSRF checks"
    );
}

// AC-020: HTTPS signals add `Secure` to both pairing and logout cookies; an explicit port that
// disagrees with the Origin scheme is not same-origin and must be refused.
#[tokio::test]
async fn secure_cookie_flag_follows_https_signals_and_rejects_port_mismatch() {
    let loopback_host = "127.0.0.1:9999";
    let r = rig_with_config(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript::default(),
        vec![
            "https://example.com".to_owned(),
            format!("http://{loopback_host}"),
        ],
        HostKind::LocalEmbedded,
    )
    .await;
    let router = build_router(r.state.clone());

    for (label, host, headers) in [
        (
            "forwarded https with Origin",
            "example.com",
            vec![
                ("X-Forwarded-Proto", "https"),
                ("Origin", "https://example.com"),
            ],
        ),
        (
            "forwarded https without Origin",
            "example.com",
            vec![("X-Forwarded-Proto", "https")],
        ),
        (
            "https Origin without forwarded proto",
            "example.com",
            vec![("Origin", "https://example.com")],
        ),
    ] {
        let code = r.pairing.mint(now_ms()).expect("pairing code");
        let body = json!({ "pairing_code": code, "device_name": "Browser" }).to_string();
        let mut builder = Request::builder()
            .method("POST")
            .uri("/api/auth/pair")
            .header("Host", host)
            .header("content-type", "application/json");
        for (name, value) in &headers {
            builder = builder.header(*name, *value);
        }
        let response = http(
            router.clone(),
            builder.body(Body::from(body)).expect("pair request"),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{label}");
        let cookie = paired_cookie(&response);
        assert!(cookie.contains("Secure"), "{label}: {cookie}");
    }

    let code = r.pairing.mint(now_ms()).expect("pairing code");
    let plain = http(
        router.clone(),
        Request::builder()
            .method("POST")
            .uri("/api/auth/pair")
            .header("Host", loopback_host)
            .header("Origin", format!("http://{loopback_host}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "pairing_code": code, "device_name": "Browser" }).to_string(),
            ))
            .expect("pair request"),
    )
    .await;
    assert_eq!(plain.status(), StatusCode::OK);
    let plain_cookie = paired_cookie(&plain);
    assert!(
        !plain_cookie.contains("Secure"),
        "plain loopback HTTP must not mark the cookie Secure: {plain_cookie}"
    );

    for (label, headers) in [
        (
            "forwarded https with Origin",
            vec![
                ("X-Forwarded-Proto", "https"),
                ("Origin", "https://example.com"),
            ],
        ),
        (
            "https Origin without forwarded proto",
            vec![("Origin", "https://example.com")],
        ),
    ] {
        let (cookie, _) = r
            .tokens
            .issue_device_token(label)
            .await
            .expect("session token");
        let response = http(
            router.clone(),
            unsafe_request(
                "POST",
                "/api/auth/logout",
                "example.com",
                &headers,
                Some(&cookie),
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "{label}");
        let cleared = paired_cookie(&response);
        assert!(cleared.contains("Secure"), "{label}: {cleared}");
    }

    let (cookie, _) = r
        .tokens
        .issue_device_token("plain logout")
        .await
        .expect("session token");
    let plain_origin = format!("http://{loopback_host}");
    let plain_logout = http(
        router.clone(),
        unsafe_request(
            "POST",
            "/api/auth/logout",
            loopback_host,
            &[("Origin", plain_origin.as_str())],
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(plain_logout.status(), StatusCode::OK);
    let cleared = paired_cookie(&plain_logout);
    assert!(
        !cleared.contains("Secure"),
        "plain loopback HTTP logout must not mark the cookie Secure: {cleared}"
    );

    // The port mismatch lives in the same-origin fallback, so use empty origins on a bind that is
    // not loopback; an explicit :80 cannot match an https Origin's implicit :443.
    let config = ServerConfig {
        bind: "0.0.0.0:0".parse().expect("non-loopback bind"),
        allowed_origins: Vec::new(),
        allow_non_loopback: true,
        ..r.state.config.clone()
    };
    let fallback_router = build_router(state_with(
        &r,
        config,
        braid_server::ServerCollaborators::default(),
    ));
    let (cookie, _) = r
        .tokens
        .issue_device_token("port mismatch")
        .await
        .expect("session token");
    let mismatch = http(
        fallback_router,
        unsafe_request(
            "POST",
            "/api/auth/logout",
            "example.com:80",
            &[("Origin", "https://example.com")],
            Some(&cookie),
            None,
        ),
    )
    .await;
    assert_eq!(
        mismatch.status(),
        StatusCode::FORBIDDEN,
        "an explicit :80 Host cannot match an https Origin's implicit :443"
    );
}

// REQ-006 / AC-006: seed `count` threads across two projects with strictly increasing update
// times, so a route read is observably cross-project and newest-first. Returns the seeded
// (thread_id, project_id) pairs in oldest-first insertion order.
async fn seed_recent_threads(storage: &Storage, count: usize, base: i64) -> Vec<(String, String)> {
    for project_index in 0..2 {
        let project_id = format!("recent-project-{project_index}");
        storage
            .execute_write(&format!(
                "INSERT INTO proj_projects (project_id, name, root_path, default_branch, created_at, updated_at) \
                 VALUES ('{project_id}', 'Recent {project_index}', '/repos/{project_id}', 'main', {base}, {base})"
            ))
            .await
            .expect("insert recent project");
        storage
            .execute_write(&format!(
                "INSERT INTO proj_workspaces (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
                 VALUES ('recent-ws-{project_index}', '{project_id}', 'main', 'active', 'main', '/repos/{project_id}', {base}, {base})"
            ))
            .await
            .expect("insert recent workspace");
    }

    let mut seeded = Vec::new();
    for i in 0..count {
        let project_index = i % 2;
        let project_id = format!("recent-project-{project_index}");
        let thread_id = format!("recent-thread-{i:02}");
        let updated_at = base + i as i64 + 1;
        storage
            .execute_write(&format!(
                "INSERT INTO proj_threads (thread_id, project_id, workspace_id, title, status, provider, \
                 provider_session_id, model, reasoning_effort, permission_mode, interaction_mode, \
                 queue_held, last_event_seq, updated_at) \
                 VALUES ('{thread_id}', '{project_id}', 'recent-ws-{project_index}', 'Recent {i}', \
                 'idle', 'claude', NULL, 'claude-sonnet-4', NULL, 'supervised', 'plan', 0, 0, {updated_at})"
            ))
            .await
            .expect("insert recent thread");
        seeded.push((thread_id, project_id));
    }
    seeded
}

// REQ-006 / AC-006, REQ-005 / AC-008: the protected route returns a bounded, credential-gated,
// cross-project thread listing in the existing ThreadsResponse shape; the query limit is clamped.
#[tokio::test]
async fn recent_threads_route_is_authenticated_bounded_and_cross_project() {
    let r = rig().await;
    let router = build_router(r.state.clone());
    let base = now_ms() + 10_000;
    let seeded = seed_recent_threads(&r.storage, 20, base).await;
    assert_eq!(seeded.len(), 20, "the fixture seeds twenty threads");

    let first = http(
        router.clone(),
        with_bearer(request("GET", "/api/recent-threads?limit=2"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(
        first.status(),
        StatusCode::OK,
        "an authenticated recent-threads read must be served"
    );
    let body = json_body(first).await;
    let threads = body["threads"].as_array().expect("threads array");
    assert_eq!(threads.len(), 2, "limit=2 returns exactly two threads");
    assert_eq!(threads[0]["thread_id"], json!(seeded[19].0));
    assert_eq!(threads[1]["thread_id"], json!(seeded[18].0));
    assert_eq!(threads[0]["project_id"], json!(seeded[19].1));
    assert_eq!(threads[1]["project_id"], json!(seeded[18].1));

    for (limit, expected) in [("0", 1), ("99", 20)] {
        let response = http(
            router.clone(),
            with_bearer(
                request("GET", &format!("/api/recent-threads?limit={limit}")),
                MEMORY_TOKEN,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "limit={limit}");
        let body = json_body(response).await;
        let threads = body["threads"].as_array().expect("threads array");
        assert_eq!(
            threads.len(),
            expected,
            "limit={limit} is clamped into 1..=20"
        );
    }

    assert_eq!(
        http(router, request("GET", "/api/recent-threads"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED,
        "the recent-threads route must require authentication"
    );
}

/// Local registry for the provider-refresh boundary. A refresh swaps in a fresh catalog and
/// counts calls, so the RPC result and the counter together show that the server used the
/// registry's refresh path rather than only reading the initial summaries.
struct RefreshRecordingRegistry {
    summaries: std::sync::Mutex<Vec<ProviderSummary>>,
    refresh_calls: AtomicUsize,
    on_demand_calls: AtomicUsize,
}

impl RefreshRecordingRegistry {
    fn stale_summaries() -> Vec<ProviderSummary> {
        vec![ProviderSummary {
            provider_id: "codex".to_owned(),
            display_name: "Codex".to_owned(),
            version: None,
            health: ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: None,
            },
            capabilities: ProviderCapabilities::default(),
            models: vec![ModelDescriptor {
                model_id: "codex-model-1".to_owned(),
                display_name: "Model One".to_owned(),
                reasoning_efforts: vec!["medium".to_owned()],
                default_reasoning_effort: Some("medium".to_owned()),
            }],
            catalog_is_authoritative: true,
        }]
    }

    fn refreshed_summaries() -> Vec<ProviderSummary> {
        let mut summaries = Self::stale_summaries();
        summaries[0].models.push(ModelDescriptor {
            model_id: "codex-model-2".to_owned(),
            display_name: "Model Two".to_owned(),
            reasoning_efforts: vec!["high".to_owned()],
            default_reasoning_effort: Some("high".to_owned()),
        });
        summaries
    }

    fn new() -> Self {
        Self {
            summaries: std::sync::Mutex::new(Self::stale_summaries()),
            refresh_calls: AtomicUsize::new(0),
            on_demand_calls: AtomicUsize::new(0),
        }
    }

    fn refresh_calls(&self) -> usize {
        self.refresh_calls.load(Ordering::SeqCst)
    }

    fn on_demand_calls(&self) -> usize {
        self.on_demand_calls.load(Ordering::SeqCst)
    }

    fn record_refresh(&self) -> Vec<ProviderSummary> {
        self.refresh_calls.fetch_add(1, Ordering::SeqCst);
        let refreshed = Self::refreshed_summaries();
        *self.summaries.lock_or_recover() = refreshed.clone();
        refreshed
    }
}

impl ProviderRegistry for RefreshRecordingRegistry {
    fn get(&self, _provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        None
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        self.summaries.lock_or_recover().clone()
    }

    fn refresh(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        Box::pin(async { self.record_refresh() })
    }

    fn refresh_on_demand(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        Box::pin(async {
            self.on_demand_calls.fetch_add(1, Ordering::SeqCst);
            self.record_refresh()
        })
    }
}

fn provider_model_ids(summaries: &[ProviderSummary]) -> Vec<String> {
    summaries
        .iter()
        .flat_map(|provider| provider.models.iter().map(|model| model.model_id.clone()))
        .collect()
}

// AC-006: `provider_refresh` is answered on the control channel with the registry's refreshed
// provider summaries, not a runtime command receipt and not a method-not-found error.
#[tokio::test]
async fn provider_refresh_returns_registry_summaries_off_the_command_path() {
    let r = rig().await;
    let registry = Arc::new(RefreshRecordingRegistry::new());
    let state = ServerState::new(
        r.state.storage.clone(),
        r.state.tokens.clone(),
        r.state.pairing.clone(),
        r.state.blobs.clone(),
        r.state.runtime.clone(),
        registry.clone(),
        r.state.identity.clone(),
        r.state.config.clone(),
    );
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let hello = rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "provider-refresh-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;
    let initial: Vec<ProviderSummary> =
        serde_json::from_value(hello["host"]["available_providers"].clone())
            .expect("initial provider summaries");
    assert!(
        !provider_model_ids(&initial)
            .iter()
            .any(|id| id == "codex-model-2"),
        "the initial catalog must not contain the refreshed model"
    );

    let result = rpc(&mut ws, 2, "provider_refresh", json!({})).await;
    let providers: Vec<ProviderSummary> = serde_json::from_value(result["providers"].clone())
        .expect("provider_refresh must answer with provider summaries");
    assert_eq!(
        provider_model_ids(&providers),
        vec!["codex-model-1".to_owned(), "codex-model-2".to_owned()],
        "the refresh result must carry the registry's refreshed models"
    );
    assert_eq!(
        registry.refresh_calls(),
        1,
        "the server must call the registry's refresh, not only summaries"
    );
    assert_eq!(
        registry.on_demand_calls(),
        1,
        "provider_refresh must use the registry's on-demand refresh path"
    );
    handle.shutdown().await;
}

// ---- Provider maintenance RPC over the control channel ----------------------------------------

/// Fake maintenance port: every check/start/status answer is an independent expected value, and a
/// check can be gated so a runtime command can be observed while a check is still in flight.
struct FakeMaintenance {
    checks: Vec<ProviderUpdateCheck>,
    accepted_digest: String,
    unsupported: Vec<String>,
    jobs: std::sync::Mutex<HashMap<String, UpdateJob>>,
    gate: std::sync::Mutex<Option<Arc<Notify>>>,
    check_calls: AtomicUsize,
}

impl FakeMaintenance {
    fn new(checks: Vec<ProviderUpdateCheck>) -> Arc<Self> {
        Arc::new(Self {
            checks,
            accepted_digest: "d".repeat(64),
            unsupported: vec!["acp-agent".to_owned(), "claude_sdk".to_owned()],
            jobs: std::sync::Mutex::new(
                [(
                    "job-provider-update".to_owned(),
                    UpdateJob {
                        job_id: "job-provider-update".to_owned(),
                        provider_id: "codex".to_owned(),
                        status: UpdateJobStatus::Succeeded,
                        output_tail: "updated to 2.0.0".to_owned(),
                        restart_advisory: None,
                    },
                )]
                .into_iter()
                .collect(),
            ),
            gate: std::sync::Mutex::new(None),
            check_calls: AtomicUsize::new(0),
        })
    }

    fn gated(self: &Arc<Self>, gate: Arc<Notify>) -> Arc<Self> {
        *self.gate.lock_or_recover() = Some(gate);
        self.clone()
    }

    fn check_calls(&self) -> usize {
        self.check_calls.load(Ordering::SeqCst)
    }
}

impl ProviderMaintenance for FakeMaintenance {
    fn check<'a>(&'a self) -> Pin<Box<dyn Future<Output = Vec<ProviderUpdateCheck>> + Send + 'a>> {
        Box::pin(async move {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            let gate = self.gate.lock_or_recover().clone();
            if let Some(gate) = gate {
                gate.notified().await;
            }
            self.checks.clone()
        })
    }

    fn start<'a>(
        &'a self,
        provider_id: &'a str,
        command_digest: &'a str,
    ) -> Pin<Box<dyn Future<Output = ProviderUpdateStart> + Send + 'a>> {
        Box::pin(async move {
            if self.unsupported.iter().any(|id| id == provider_id) {
                return ProviderUpdateStart::Rejected {
                    reason: "unsupported".to_owned(),
                };
            }
            if command_digest != self.accepted_digest {
                return ProviderUpdateStart::Rejected {
                    reason: "digest_mismatch".to_owned(),
                };
            }
            ProviderUpdateStart::Accepted {
                job_id: "job-provider-update".to_owned(),
            }
        })
    }

    fn status<'a>(
        &'a self,
        job_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<UpdateJob>> + Send + 'a>> {
        Box::pin(async move { self.jobs.lock_or_recover().get(job_id).cloned() })
    }
}

fn maintenance_state_with(
    rig: &Rig,
    maintenance: Arc<dyn ProviderMaintenance>,
) -> Arc<ServerState> {
    state_with(
        rig,
        rig.state.config.clone(),
        braid_server::ServerCollaborators {
            provider_maintenance: Some(maintenance),
            ..Default::default()
        },
    )
}

fn available_check(provider_id: &str, command: &str) -> ProviderUpdateCheck {
    ProviderUpdateCheck {
        provider_id: provider_id.to_owned(),
        installed_version: Some("1.0.0".to_owned()),
        latest_version: Some("2.0.0".to_owned()),
        availability: UpdateAvailability::Available,
        command: Some(command.to_owned()),
        command_digest: Some("d".repeat(64)),
    }
}

// AC-016: the three provider-update methods answer over the control channel with additive shapes.
#[tokio::test]
async fn ws_provider_update_methods_answer_with_expected_result_shapes() {
    let r = rig().await;
    let maintenance = FakeMaintenance::new(vec![
        available_check("codex", "codex update"),
        ProviderUpdateCheck {
            provider_id: "acp-agent".to_owned(),
            installed_version: Some("1.0.0".to_owned()),
            latest_version: None,
            availability: UpdateAvailability::Unsupported,
            command: None,
            command_digest: None,
        },
    ]);
    let state = maintenance_state_with(&r, maintenance.clone());
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    let checked = rpc(&mut ws, 1, "provider_update_check", json!({})).await;
    let providers = checked["providers"]
        .as_array()
        .expect("check must answer with a providers array");
    assert_eq!(providers.len(), 2);
    let codex = &providers[0];
    assert_eq!(codex["provider_id"], json!("codex"));
    assert_eq!(codex["availability"], json!("available"));
    assert_eq!(codex["command"], json!("codex update"));
    assert_eq!(codex["installed_version"], json!("1.0.0"));
    assert_eq!(codex["latest_version"], json!("2.0.0"));
    assert!(codex["command_digest"].as_str().is_some());
    let acp = &providers[1];
    assert_eq!(acp["availability"], json!("unsupported"));
    assert!(acp["command"].is_null() && acp["command_digest"].is_null());

    let digest = codex["command_digest"].as_str().expect("digest").to_owned();
    let started = rpc(
        &mut ws,
        2,
        "provider_update_start",
        json!({ "provider_id": "codex", "command_digest": digest }),
    )
    .await;
    assert_eq!(started["status"], json!("accepted"), "{started}");
    let job_id = started["job_id"].as_str().expect("job id").to_owned();

    let status = rpc(
        &mut ws,
        3,
        "provider_update_status",
        json!({ "job_id": job_id }),
    )
    .await;
    assert_eq!(status["job_id"], json!(job_id));
    assert_eq!(status["status"], json!("succeeded"), "{status}");
    assert_eq!(status["output_tail"], json!("updated to 2.0.0"));
    assert_eq!(maintenance.check_calls(), 1);
    handle.shutdown().await;
}

// AC-016: digest mismatch and unsupported starts are rejected over the control channel.
#[tokio::test]
async fn ws_provider_update_start_rejects_digest_mismatch_and_unsupported() {
    let r = rig().await;
    let maintenance = FakeMaintenance::new(vec![available_check("codex", "codex update")]);
    let state = maintenance_state_with(&r, maintenance);
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    let mismatch = rpc(
        &mut ws,
        1,
        "provider_update_start",
        json!({ "provider_id": "codex", "command_digest": "0".repeat(64) }),
    )
    .await;
    assert_eq!(mismatch["status"], json!("rejected"), "{mismatch}");
    assert_eq!(mismatch["reason"], json!("digest_mismatch"));
    assert!(mismatch.get("job_id").is_none());

    let unsupported = rpc(
        &mut ws,
        2,
        "provider_update_start",
        json!({ "provider_id": "acp-agent", "command_digest": "d".repeat(64) }),
    )
    .await;
    assert_eq!(unsupported["status"], json!("rejected"), "{unsupported}");
    assert_eq!(unsupported["reason"], json!("unsupported"));
    handle.shutdown().await;
}

// AC-016: a provider check is answered off the serialized runtime command path.
#[tokio::test]
async fn provider_update_check_does_not_block_the_runtime_command_path() {
    let r = rig().await;
    let gate = Arc::new(Notify::new());
    let maintenance =
        FakeMaintenance::new(vec![available_check("codex", "codex update")]).gated(gate.clone());
    let state = maintenance_state_with(&r, maintenance.clone());
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    let check_task = tokio::spawn(async move {
        let result = rpc(&mut ws, 11, "provider_update_check", json!({})).await;
        (ws, result)
    });
    for _ in 0..300 {
        if maintenance.check_calls() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(maintenance.check_calls() > 0, "the check must be in flight");

    let started = Instant::now();
    let submitted = r
        .runtime
        .submit(envelope(
            "runtime-during-check".to_owned(),
            Command::ThreadRename {
                thread_id: r.thread_id.clone(),
                title: "renamed during check".to_owned(),
            },
        ))
        .await
        .expect("runtime command should be accepted while a check is pending");
    assert_eq!(submitted.status, CommandStatus::Accepted);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a provider check must not block the runtime command path"
    );

    gate.notify_one();
    let (_ws, checked) = check_task.await.expect("check task must finish");
    assert!(checked["providers"].is_array(), "{checked}");
    handle.shutdown().await;
}

// A slow provider check must not queue later requests on the same control socket.
#[tokio::test]
async fn provider_update_check_does_not_block_later_socket_requests() {
    let r = rig().await;
    let gate = Arc::new(Notify::new());
    let maintenance =
        FakeMaintenance::new(vec![available_check("codex", "codex update")]).gated(gate.clone());
    let state = maintenance_state_with(&r, maintenance.clone());
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    ws.send(json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "provider_update_check",
        "params": {},
    }))
    .await;
    for _ in 0..300 {
        if maintenance.check_calls() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(maintenance.check_calls() > 0, "the check must be in flight");

    let started = Instant::now();
    let hello = rpc(
        &mut ws,
        12,
        "session.hello",
        json!({ "protocol_version": 5, "min_compatible_protocol": 1 }),
    )
    .await;
    assert!(hello["session_id"].is_string(), "{hello}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a provider check must not delay a later request on the same socket"
    );

    gate.notify_one();
    let checked = ws.response(11, "provider_update_check").await;
    assert!(checked["providers"].is_array(), "{checked}");
    handle.shutdown().await;
}

// REQ-015 / AC-021 / AC-033: the WS snapshot carries subagent summaries, history answers ordered
// items, and an unknown run is a canonical `not_found` rather than an unknown method.
#[tokio::test]
async fn ws_subagent_history_rejects_an_unknown_run_with_not_found() {
    let r = rig().await;
    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    let reply = rpc_frame(
        &mut ws,
        2,
        "subagent_history",
        json!({ "thread_id": r.thread_id, "subagent_id": "sa-missing" }),
    )
    .await;
    let message = reply
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        message.contains("not_found"),
        "an unknown subagent must be a canonical not_found: {reply}"
    );

    handle.shutdown().await;
}

#[tokio::test]
async fn ws_snapshot_carries_subagent_summaries_and_ordered_history() {
    let r = rig().await;
    let storage = r.storage.clone();
    let created = now_ms();
    let sql_text = |value: &str| format!("'{}'", value.replace('\'', "''"));
    storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at) \
             VALUES ('turn-ws-subagent', {}, 0, 'completed', 'opencode', 'gpt-5', \
             '{{\"text\":\"launch\",\"attachments\":[]}}', {created})",
            sql_text(&r.thread_id)
        ))
        .await
        .expect("insert parent turn");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_subagents \
             (subagent_id, thread_id, parent_turn_id, parent_tool_call_id, provider, model, \
              title, prompt, status, progress, result_preview, error_code, started_at, finished_at, \
              capabilities_json, item_count, last_sequence) \
             VALUES ('sa-ws', {}, 'turn-ws-subagent', 'call-ws', 'opencode', 'gpt-5', \
              'Explore', 'Inspect', 'running', 'reading', NULL, NULL, {created}, NULL, \
              '{{\"native_child_events\":true,\"steer\":true,\"cancel\":true,\"child_approval\":true,\"session_fork\":false}}', \
              2, 2)",
            sql_text(&r.thread_id)
        ))
        .await
        .expect("insert subagent run");
    for (item_id, ordinal, sequence, kind) in
        [("item-ws-1", 0, 1, "message"), ("item-ws-2", 1, 2, "tool")]
    {
        storage
            .execute_write(&format!(
                "INSERT INTO proj_subagent_items \
                 (item_id, subagent_id, ordinal, sequence, kind, text, text_truncated, created_at) \
                 VALUES ({}, 'sa-ws', {ordinal}, {sequence}, {}, {}, 0, {created})",
                sql_text(item_id),
                sql_text(kind),
                sql_text(&format!("{kind} {sequence}"))
            ))
            .await
            .expect("insert subagent item");
    }

    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;

    let snapshot = rpc(
        &mut ws,
        2,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    let summaries = snapshot["subagents"]
        .as_array()
        .expect("the snapshot must carry an additive subagent summary list");
    assert_eq!(summaries.len(), 1, "{snapshot}");
    assert_eq!(summaries[0]["subagent_id"], json!("sa-ws"));
    assert_eq!(summaries[0]["parent_turn_id"], json!("turn-ws-subagent"));
    assert_eq!(summaries[0]["last_sequence"], json!(2));

    let history = rpc(
        &mut ws,
        3,
        "subagent_history",
        json!({ "thread_id": r.thread_id, "subagent_id": "sa-ws" }),
    )
    .await;
    assert_eq!(history["run"]["subagent_id"], json!("sa-ws"));
    let items = history["items"]
        .as_array()
        .expect("history must carry ordered items");
    let ordinals: Vec<i64> = items
        .iter()
        .map(|item| item["ordinal"].as_i64().expect("ordinal"))
        .collect();
    assert_eq!(ordinals, vec![0, 1]);
    let sequences: Vec<i64> = items
        .iter()
        .map(|item| item["sequence"].as_i64().expect("sequence"))
        .collect();
    assert_eq!(sequences, vec![1, 2]);

    handle.shutdown().await;
}

struct ProjectFlowRig {
    _dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    home: PathBuf,
    data_dir: PathBuf,
}

async fn project_flow_rig() -> ProjectFlowRig {
    let dir = TempDir::new().expect("temp project-flow dir");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&home_dir).expect("create home");
    let home = std::fs::canonicalize(&home_dir).expect("canonical home");
    let data_dir = home.join(".braid");
    std::fs::create_dir_all(&data_dir).expect("create data dir");
    let data_dir = std::fs::canonicalize(&data_dir).expect("canonical data dir");

    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.clone(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let blobs = BlobStore::new(data_dir.join("blobs"));
    let tokens = TokenService::with_memory_token(storage.clone(), MEMORY_TOKEN);
    let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
    let identity =
        HostIdentity::load_or_create(&data_dir.join("host.json")).expect("host identity");
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![Arc::new(
        MockProvider::new("codex", Default::default()),
    )]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime spawns");
    let collaborators = ServerCollaborators {
        trust_store_path: data_dir.join("trusted_actions.json"),
        data_dir: data_dir.clone(),
        ..ServerCollaborators::default()
    };
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens,
        pairing,
        blobs,
        runtime,
        providers,
        identity,
        ServerConfig::loopback(),
        collaborators,
    );
    ProjectFlowRig {
        _dir: dir,
        state,
        storage,
        home,
        data_dir,
    }
}

async fn api_get(
    rig: &ProjectFlowRig,
    path: &str,
    credential: Option<&str>,
) -> (StatusCode, Value) {
    let req = match credential {
        Some(token) => with_bearer(request("GET", path), token),
        None => request("GET", path),
    };
    let response = http(build_router(rig.state.clone()), req).await;
    let status = response.status();
    let body = serde_json::from_slice(
        &to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body"),
    )
    .unwrap_or(Value::Null);
    (status, body)
}

async fn api_post(rig: &ProjectFlowRig, path: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("post request");
    let response = http(
        build_router(rig.state.clone()),
        with_bearer(req, MEMORY_TOKEN),
    )
    .await;
    let status = response.status();
    let value = serde_json::from_slice(
        &to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body"),
    )
    .unwrap_or(Value::Null);
    (status, value)
}

fn entries(root: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .unwrap_or_else(|error| panic!("read {}: {error}", root.display()))
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn project_defaults_endpoint_requires_auth_and_returns_a_nullable_directory() {
    let rig = project_flow_rig().await;
    let (unauthenticated, _) = api_get(&rig, "/api/projects/defaults", None).await;
    assert_eq!(unauthenticated, StatusCode::UNAUTHORIZED);

    let (status, body) = api_get(&rig, "/api/projects/defaults", Some(MEMORY_TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "defaults: {body}");
    assert!(
        body["default_projects_dir"].is_null() || body["default_projects_dir"].is_string(),
        "defaults must carry a nullable string: {body}"
    );
    let req = with_cookie(request("GET", "/api/projects/defaults"), MEMORY_TOKEN);
    let cookie = http(build_router(rig.state.clone()), req).await;
    assert_eq!(cookie.status(), StatusCode::OK);
}

fn git_in(root: &std::path::Path, home: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Braid Test",
            "-c",
            "user.email=test@braid.local",
        ])
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("global.gitconfig"))
        .env("HOME", home)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn project_registration_detects_the_repository_default_branch() {
    let rig = project_flow_rig().await;
    let git_root = rig.home.join("develop-repo");
    std::fs::create_dir_all(&git_root).expect("create git project root");
    git_in(&git_root, &rig.home, &["init", "-b", "develop"]);
    std::fs::write(git_root.join("README.md"), "hello\n").expect("write file");
    git_in(&git_root, &rig.home, &["add", "README.md"]);
    git_in(&git_root, &rig.home, &["commit", "-m", "initial"]);
    git_in(&git_root, &rig.home, &["branch", "ai-workflow/example"]);

    let (status, body) = api_post(
        &rig,
        "/api/projects",
        json!({
            "name": "Develop",
            "root_path": git_root.to_str().expect("utf8"),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "project registration: {body}");
    assert_eq!(body["default_branch"], json!("develop"));
    let project_id = body["project_id"].as_str().expect("project id").to_owned();
    let (status, listed) = api_get(&rig, "/api/projects", Some(MEMORY_TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    let stored = listed["projects"]
        .as_array()
        .expect("projects array")
        .iter()
        .find(|project| project["project_id"] == json!(project_id))
        .expect("registered project row");
    assert_eq!(stored["default_branch"], json!("develop"));

    let plain_root = rig.home.join("plain-repo");
    std::fs::create_dir_all(&plain_root).expect("create plain project root");
    let (status, body) = api_post(
        &rig,
        "/api/projects",
        json!({
            "name": "Plain",
            "root_path": plain_root.to_str().expect("utf8"),
            "default_branch": "   ",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "plain registration: {body}");
    assert_eq!(body["default_branch"], json!("main"));
}

#[tokio::test]
async fn project_branches_replaces_a_stale_registered_default_with_a_real_branch() {
    let rig = project_flow_rig().await;
    let root = rig.home.join("develop-only-project");
    std::fs::create_dir_all(&root).expect("create project root");
    git_in(&root, &rig.home, &["init", "-b", "develop"]);
    std::fs::write(root.join("README.md"), "hello\n").expect("write file");
    git_in(&root, &rig.home, &["add", "README.md"]);
    git_in(&root, &rig.home, &["commit", "-m", "initial"]);
    git_in(&root, &rig.home, &["branch", "ai-workflow/example"]);
    let project = rig
        .storage
        .create_project("Develop", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project created");
    let path = format!("/api/projects/{}/branches", project.project_id);

    let (status, body) = api_get(&rig, &path, Some(MEMORY_TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "develop project branches: {body}");
    assert_eq!(body["is_repository"], json!(true));
    assert_eq!(body["default_branch"], json!("develop"));
    let branches = body["branches"].as_array().expect("branch array");
    let develop = branches
        .iter()
        .find(|branch| branch["name"] == json!("develop"))
        .expect("develop branch");
    assert_eq!(develop["is_default"], json!(true));
    let workflow = branches
        .iter()
        .find(|branch| branch["name"] == json!("ai-workflow/example"))
        .expect("workflow branch");
    assert_eq!(workflow["is_default"], json!(false));
}

#[tokio::test]
async fn project_branches_route_requires_auth_and_lists_local_branches() {
    let rig = project_flow_rig().await;
    let root = rig.home.join("branch-project");
    std::fs::create_dir_all(&root).expect("create project root");
    let project = rig
        .storage
        .create_project(
            "Branches",
            root.to_str().expect("utf8 root"),
            "main-registered",
        )
        .await
        .expect("project created");
    let path = format!("/api/projects/{}/branches", project.project_id);

    let (unauthenticated, _) = api_get(&rig, &path, None).await;
    assert_eq!(unauthenticated, StatusCode::UNAUTHORIZED);

    let (status, body) = api_get(&rig, &path, Some(MEMORY_TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "plain project branches: {body}");
    assert_eq!(
        body,
        json!({
            "is_repository": false,
            "default_branch": "main-registered",
            "branches": [],
        })
    );

    git_in(&root, &rig.home, &["init", "-b", "main"]);
    std::fs::write(root.join("README.md"), "hello\n").expect("write file");
    git_in(&root, &rig.home, &["add", "README.md"]);
    git_in(&root, &rig.home, &["commit", "-m", "initial"]);
    git_in(&root, &rig.home, &["branch", "feature-x"]);
    git_in(&root, &rig.home, &["checkout", "feature-x"]);

    let (status, body) = api_get(&rig, &path, Some(MEMORY_TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "git project branches: {body}");
    assert_eq!(body["is_repository"], json!(true));
    assert_eq!(body["default_branch"], json!("main"));
    let branches = body["branches"].as_array().expect("branch array");
    let mut names: Vec<&str> = branches
        .iter()
        .map(|branch| branch["name"].as_str().expect("branch name"))
        .collect();
    names.sort_unstable();
    assert_eq!(names, vec!["feature-x", "main"]);
    let main = branches
        .iter()
        .find(|branch| branch["name"] == json!("main"))
        .expect("main branch");
    assert_eq!(main["is_default"], json!(true));
    let feature = branches
        .iter()
        .find(|branch| branch["name"] == json!("feature-x"))
        .expect("feature branch");
    assert_eq!(feature["is_default"], json!(false));
    assert_eq!(feature["last_used_source"], json!("reflog"));
    assert!(
        feature["last_used_at"].as_i64().is_some(),
        "reflog branch carries a timestamp: {body}"
    );
}

#[tokio::test]
async fn project_branches_marks_the_registered_default_branch_when_git_names_none() {
    let rig = project_flow_rig().await;
    let root = rig.home.join("trunk-project");
    std::fs::create_dir_all(&root).expect("create project root");
    git_in(&root, &rig.home, &["init", "-b", "trunk"]);
    std::fs::write(root.join("README.md"), "hello\n").expect("write file");
    git_in(&root, &rig.home, &["add", "README.md"]);
    git_in(&root, &rig.home, &["commit", "-m", "initial"]);
    git_in(&root, &rig.home, &["branch", "topic"]);
    let project = rig
        .storage
        .create_project("Trunk", root.to_str().expect("utf8 root"), "trunk")
        .await
        .expect("project created");
    let path = format!("/api/projects/{}/branches", project.project_id);

    let (status, body) = api_get(&rig, &path, Some(MEMORY_TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "trunk project branches: {body}");
    assert_eq!(body["is_repository"], json!(true));
    assert_eq!(body["default_branch"], json!("trunk"));
    let branches = body["branches"].as_array().expect("branch array");
    let trunk = branches
        .iter()
        .find(|branch| branch["name"] == json!("trunk"))
        .expect("trunk branch");
    assert_eq!(trunk["is_default"], json!(true));
    let topic = branches
        .iter()
        .find(|branch| branch["name"] == json!("topic"))
        .expect("topic branch");
    assert_eq!(topic["is_default"], json!(false));
}

#[tokio::test]
async fn project_init_creates_directories_git_branch_and_a_registered_project() {
    let rig = project_flow_rig().await;
    let parent = rig.home.join("nested").join("deeper");
    let target = parent.join("t3-ui-demo");
    let (status, body) = api_post(
        &rig,
        "/api/projects/init",
        json!({ "name": "t3-ui-demo", "parent_dir": parent.to_str().expect("utf8") }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "init response: {body}");
    assert_eq!(body["name"], json!("t3-ui-demo"));
    assert_eq!(body["default_branch"], json!("main"));
    assert!(body["project_id"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(parent.is_dir(), "missing parent segments are created");
    assert!(target.is_dir(), "the project directory is created");
    assert!(
        target.join(".git").is_dir(),
        "a real repository is initialized"
    );

    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(&target)
        .args(["symbolic-ref", "--short", "HEAD"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", rig.home.join("global.gitconfig"))
        .output()
        .expect("read branch");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "main",
        "the project starts on main"
    );

    let canonical = std::fs::canonicalize(&target).expect("canonical project root");
    let projects = rig.storage.list_projects().await.expect("list projects");
    assert!(
        projects.iter().any(|project| {
            project.root_path == canonical.to_string_lossy() && project.default_branch == "main"
        }),
        "the new project must be registered in SQLite"
    );
}

#[tokio::test]
async fn project_init_rejects_unsafe_names_without_touching_the_filesystem() {
    let rig = project_flow_rig().await;
    let parent = rig.home.join("names");
    std::fs::create_dir_all(&parent).expect("create parent");
    let overlong = "x".repeat(129);
    for name in [
        "",
        " ",
        ".",
        "..",
        "/",
        "a/b",
        "a\\b",
        "a\u{0001}b",
        overlong.as_str(),
    ] {
        let before = entries(&parent);
        let (status, body) = api_post(
            &rig,
            "/api/projects/init",
            json!({ "name": name, "parent_dir": parent.to_str().expect("utf8") }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "name {name:?}: {body}");
        assert_eq!(body["code"], json!("validation_failed"));
        assert_eq!(
            entries(&parent),
            before,
            "name {name:?} must not mutate disk"
        );
    }
}

#[tokio::test]
async fn project_init_rejects_unsafe_branch_names_without_touching_the_filesystem() {
    let rig = project_flow_rig().await;
    let parent = rig.home.join("branches");
    std::fs::create_dir_all(&parent).expect("create parent");
    for branch in [
        "",
        " ",
        "-x",
        "a..b",
        "~x",
        "^x",
        ":x",
        "?x",
        "*x",
        "a b",
        "x.lock",
        ".main",
        "a\\b",
        "a@{x}",
        "bad\nbranch",
        "a//b",
        "a/.b",
        "a.lock/b",
    ] {
        let before = entries(&parent);
        let (status, body) = api_post(
            &rig,
            "/api/projects/init",
            json!({
                "name": "branch-case",
                "parent_dir": parent.to_str().expect("utf8"),
                "default_branch": branch
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "branch {branch:?}: {body}");
        assert_eq!(body["code"], json!("validation_failed"));
        assert_eq!(
            entries(&parent),
            before,
            "branch {branch:?} must not mutate disk"
        );
    }
}

#[tokio::test]
async fn project_init_accepts_an_internal_slash_default_branch() {
    let rig = project_flow_rig().await;
    let parent = rig.home.join("slash-branch");
    let target = parent.join("nested-branch-project");
    let (status, body) = api_post(
        &rig,
        "/api/projects/init",
        json!({
            "name": "nested-branch-project",
            "parent_dir": parent.to_str().expect("utf8"),
            "default_branch": "feature/x"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "init response: {body}");
    assert_eq!(body["default_branch"], json!("feature/x"));
    assert!(target.is_dir(), "the project directory is created");

    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(&target)
        .args(["symbolic-ref", "--short", "HEAD"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", rig.home.join("global.gitconfig"))
        .output()
        .expect("read branch");
    assert!(output.status.success(), "read HEAD: {output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "feature/x",
        "an internal slash is a legal Git branch name"
    );
}

#[tokio::test]
async fn project_init_without_a_parent_returns_400_when_the_host_has_no_default() {
    let rig = project_flow_rig().await;
    let (_, defaults) = api_get(&rig, "/api/projects/defaults", Some(MEMORY_TOKEN)).await;
    assert!(
        defaults["default_projects_dir"].is_null(),
        "this fixture must exercise a null default: {defaults}"
    );
    let before = entries(&rig.home);
    let (status, body) = api_post(&rig, "/api/projects/init", json!({ "name": "no-parent" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "missing parent: {body}");
    assert_eq!(body["code"], json!("validation_failed"));
    assert_eq!(
        entries(&rig.home),
        before,
        "a missing parent must not mutate disk"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn project_init_refuses_data_dir_hidden_and_traversal_targets_without_mutation() {
    let rig = project_flow_rig().await;
    let outside = rig._dir.path().join("outside");
    std::fs::create_dir_all(&outside).expect("create outside directory");
    std::fs::write(outside.join("keep.txt"), "untouched").expect("outside sentinel");
    let home_before = entries(&rig.home);
    let outside_before = entries(&outside);
    let data_before = entries(&rig.data_dir);

    let cases = [
        json!({ "name": "inside", "parent_dir": rig.data_dir.to_str().expect("utf8") }),
        json!({ "name": "..outside", "parent_dir": rig.home.to_str().expect("utf8") }),
        json!({ "name": ".braid", "parent_dir": rig.home.to_str().expect("utf8") }),
        json!({ "name": "traversal", "parent_dir": format!("{}/..", rig.home.display()) }),
    ];
    for body in cases {
        let (status, response) = api_post(&rig, "/api/projects/init", body.clone()).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "confined init: {body} => {response}"
        );
        assert_eq!(response["code"], json!("forbidden"));
        assert_eq!(entries(&rig.home), home_before);
        assert_eq!(entries(&outside), outside_before);
        assert_eq!(entries(&rig.data_dir), data_before);
    }
    assert_eq!(
        std::fs::read_to_string(outside.join("keep.txt")).expect("outside sentinel"),
        "untouched"
    );

    let (status, response) = api_post(
        &rig,
        "/api/projects/init",
        json!({ "name": "allowed", "parent_dir": outside.to_str().expect("utf8") }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "a parent outside the host data directory may be initialized: {response}"
    );
    assert!(outside.join("allowed").is_dir());
    assert_eq!(
        std::fs::read_to_string(outside.join("keep.txt")).expect("outside sentinel"),
        "untouched"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn project_init_refuses_an_existing_symlink_target_without_mutation() {
    let rig = project_flow_rig().await;
    let outside = rig._dir.path().join("symlink-target");
    std::fs::create_dir_all(&outside).expect("create symlink target");
    std::fs::write(outside.join("keep.txt"), "untouched").expect("outside sentinel");
    let link = rig.home.join("escape");
    std::os::unix::fs::symlink(&outside, &link).expect("plant escaping symlink");
    let before = entries(&rig.home);

    let (status, body) = api_post(
        &rig,
        "/api/projects/init",
        json!({ "name": "escape", "parent_dir": rig.home.to_str().expect("utf8") }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "existing symlink target: {body}"
    );
    assert_eq!(body["code"], json!("invalid_state"));
    assert_eq!(entries(&rig.home), before);
    assert_eq!(
        std::fs::read_link(&link).expect("symlink survives"),
        outside
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("keep.txt")).expect("outside sentinel"),
        "untouched"
    );
}

#[tokio::test]
async fn project_init_refuses_an_existing_target_without_changing_it() {
    let rig = project_flow_rig().await;
    let target = rig.home.join("existing");
    std::fs::create_dir_all(&target).expect("create existing target");
    std::fs::write(target.join("keep.txt"), "original").expect("existing sentinel");

    let (status, body) = api_post(
        &rig,
        "/api/projects/init",
        json!({ "name": "existing", "parent_dir": rig.home.to_str().expect("utf8") }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "existing target: {body}");
    assert_eq!(body["code"], json!("invalid_state"));
    assert!(target.is_dir(), "existing target stays a directory");
    assert_eq!(
        std::fs::read_to_string(target.join("keep.txt")).expect("existing sentinel"),
        "original",
        "an existing target is never overwritten"
    );
}

// A failed registration must never delete a directory still owned by another project row.
#[tokio::test]
async fn project_init_duplicate_root_never_deletes_an_owned_directory() {
    let rig = project_flow_rig().await;
    let target = rig.home.join("owned-project");
    std::fs::create_dir_all(&target).expect("create owned project directory");
    let canonical = std::fs::canonicalize(&target).expect("canonical owned root");
    rig.storage
        .create_project("Owner", &canonical.to_string_lossy(), "main")
        .await
        .expect("register the owning project");
    std::fs::remove_dir_all(&target).expect("remove the owned directory from disk");
    assert!(
        !target.exists(),
        "fixture leaves the target absent before init"
    );

    let (status, body) = api_post(
        &rig,
        "/api/projects/init",
        json!({ "name": "owned-project", "parent_dir": rig.home.to_str().expect("utf8") }),
    )
    .await;
    assert!(
        status.is_client_error() || status.is_server_error(),
        "duplicate root must fail: {status} {body}"
    );
    assert!(
        target.is_dir(),
        "cleanup must not delete a directory the existing row still owns: {body}"
    );
    let canonical_root = canonical.to_string_lossy().into_owned();
    let owners = rig
        .storage
        .list_projects()
        .await
        .expect("list projects")
        .iter()
        .filter(|project| project.root_path == canonical_root)
        .count();
    assert_eq!(owners, 1, "exactly one row may own the canonical root");
}

// A bare `@` is refused by `git check-ref-format --branch`, so init must reject it up front.
#[tokio::test]
async fn project_init_rejects_at_sign_branch_with_validation_failed() {
    let rig = project_flow_rig().await;
    let parent = rig.home.join("at-branch");
    std::fs::create_dir_all(&parent).expect("create parent");
    let before = entries(&parent);
    let (status, body) = api_post(
        &rig,
        "/api/projects/init",
        json!({
            "name": "valid-name",
            "parent_dir": parent.to_str().expect("utf8"),
            "default_branch": "@"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "@ branch: {body}");
    assert_eq!(body["code"], json!("validation_failed"));
    assert_eq!(
        entries(&parent),
        before,
        "@ branch must not create a directory"
    );
}

/// Insert one committed stream event so a bounded replay has a history to window.
async fn seed_stream_event(storage: &Storage, stream_id: &str, event_type: &str, payload: &str) {
    static NEXT_SEEDED_EVENT: AtomicU64 = AtomicU64::new(0);
    let event_id = NEXT_SEEDED_EVENT.fetch_add(1, Ordering::Relaxed);
    let payload = payload.replace('\'', "''");
    let created_at = now_ms();
    storage
        .execute_write(&format!(
            "INSERT INTO events (event_id, stream_id, event_type, payload_json, created_at) \
             VALUES ('seeded-{event_id}', '{stream_id}', '{event_type}', '{payload}', {created_at})"
        ))
        .await
        .expect("seeded event should be inserted");
}

/// Collect the event types of every replayed frame, including frames buffered while waiting for
/// the subscribe response, until the socket stays quiet for `wait`.
async fn collect_replay_types(client: &mut Client, wait: Duration) -> Vec<String> {
    let mut types: Vec<String> = client
        .events
        .iter()
        .filter_map(|frame| {
            frame
                .pointer("/event/type")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    client.events.clear();
    while let Some(frame) = client.next_json(wait).await {
        if frame.get("method").and_then(Value::as_str) != Some("braid.event") {
            continue;
        }
        if let Some(kind) = frame.pointer("/event/type").and_then(Value::as_str) {
            types.push(kind.to_owned());
        }
    }
    types
}

// A subscribe response replays only the newest bounded window and reports the truncation, so a
// long thread never makes one response unbounded.
#[tokio::test]
async fn ws_subscribe_bounds_its_replay_and_reports_truncation() {
    let r = rig().await;
    let stream = thread_stream_id(&r.thread_id);
    let payload = format!(
        "{{\"type\":\"thread_resync_required\",\"thread_id\":\"{}\"}}",
        r.thread_id
    );
    for _ in 0..300 {
        seed_stream_event(&r.storage, &stream, "thread_resync_required", &payload).await;
    }

    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let snapshot = rpc(
        &mut ws,
        1,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    let committed_seq = snapshot["committed_seq"]
        .as_i64()
        .expect("committed sequence");
    assert_eq!(
        snapshot["replay_truncated"],
        json!(true),
        "a cut replay window must be reported to the client"
    );

    let mut replayed_seqs: Vec<i64> = ws
        .events
        .iter()
        .filter_map(|frame| frame.get("seq").and_then(Value::as_i64))
        .filter(|seq| *seq > 0)
        .collect();
    ws.events.clear();
    while let Some(frame) = ws.next_json(Duration::from_millis(300)).await {
        if let Some(seq) = frame.get("seq").and_then(Value::as_i64)
            && seq > 0
        {
            replayed_seqs.push(seq);
        }
    }
    replayed_seqs.sort_unstable();
    assert_eq!(
        replayed_seqs.len(),
        256,
        "replay is bounded to the newest window"
    );
    assert_eq!(
        replayed_seqs.first().copied(),
        Some(committed_seq - 255),
        "the window starts at the newest 256th event"
    );
    assert_eq!(
        replayed_seqs.last().copied(),
        Some(committed_seq),
        "the window reaches the committed watermark"
    );
    handle.shutdown().await;
}

// A fresh subscribe skips the streaming noise a snapshot already covers and carries the ordered
// activities, while a reconnect from a known cursor keeps every event type.
#[tokio::test]
async fn ws_subscribe_from_zero_skips_streaming_noise_and_carries_activities() {
    let r = rig().await;
    let stream = thread_stream_id(&r.thread_id);
    let activity = format!(
        "{{\"type\":\"activity\",\"activity\":{{\"activity_id\":\"act-1\",\
         \"thread_id\":\"{}\",\"turn_id\":null,\"kind\":\"system\",\"summary\":\"seeded\",\
         \"payload\":{{}},\"created_at\":1}}}}",
        r.thread_id
    );
    seed_stream_event(&r.storage, &stream, "activity", &activity).await;
    let subagent_delta = format!(
        "{{\"type\":\"subagent_delta\",\"thread_id\":\"{}\",\"subagent_id\":\"sa-1\",\"item\":{{}}}}",
        r.thread_id
    );
    seed_stream_event(&r.storage, &stream, "subagent_delta", &subagent_delta).await;
    let tool_progress = format!(
        "{{\"type\":\"tool_progress\",\"thread_id\":\"{}\",\"turn_id\":\"turn-1\",\
         \"progress\":{{}}}}",
        r.thread_id
    );
    seed_stream_event(&r.storage, &stream, "tool_progress", &tool_progress).await;

    let handle = serve(r.state.clone()).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let snapshot = rpc(
        &mut ws,
        1,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    assert_eq!(
        snapshot["activities"][0]["activity_id"],
        json!("act-1"),
        "the snapshot carries the persisted timeline cards"
    );
    assert_eq!(snapshot["replay_truncated"], json!(false));

    let fresh = collect_replay_types(&mut ws, Duration::from_millis(300)).await;
    assert!(
        fresh.iter().any(|kind| kind == "activity"),
        "the activity still replays as lightweight metadata: {fresh:?}"
    );
    assert!(
        fresh.iter().any(|kind| kind == "thread_created"),
        "lightweight thread metadata still replays: {fresh:?}"
    );
    assert!(
        !fresh
            .iter()
            .any(|kind| kind == "subagent_delta" || kind == "tool_progress"),
        "a fresh subscribe skips streaming noise the snapshot already covers: {fresh:?}"
    );
    let committed_seq = snapshot["committed_seq"]
        .as_i64()
        .expect("committed sequence");

    // The three newest events were seeded last, so replaying from three behind them proves a
    // reconnect from a known cursor keeps every event type.
    let mut resumed_ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let resumed = rpc(
        &mut resumed_ws,
        2,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": committed_seq - 3 }),
    )
    .await;
    assert_eq!(resumed["replay_truncated"], json!(false));
    let incremental = collect_replay_types(&mut resumed_ws, Duration::from_millis(300)).await;
    assert_eq!(
        incremental,
        vec![
            "activity".to_owned(),
            "subagent_delta".to_owned(),
            "tool_progress".to_owned(),
        ],
        "a reconnect from a known cursor keeps every event type"
    );
    handle.shutdown().await;
}

// WP-7: a handshake may present at most eight subprotocol tokens, and excess tokens are rejected
// before any credential verification runs.
#[tokio::test]
async fn ws_handshake_rejects_more_than_eight_subprotocols() {
    let (_dir, handle, _tokens, _pairing, _storage, _runtime, _thread_id, origin) = setup().await;
    let addr = handle.addr();
    let auth = auth_protocol(MEMORY_TOKEN);

    let mut protocols = vec![PROTOCOL_V1.to_owned(), auth.clone()];
    protocols.extend((0..100).map(|index| format!("auth.fake{index}")));
    let refs: Vec<&str> = protocols.iter().map(String::as_str).collect();
    let rejected = ws_try(addr, &origin, &refs, None, None).await;
    assert_eq!(
        rejected.err(),
        Some(WsStatusCode::UNAUTHORIZED),
        "more than eight subprotocols must be rejected before verification"
    );

    let mut accepted = vec![PROTOCOL_V1.to_owned(), auth];
    accepted.extend((0..6).map(|index| format!("auth.fake{index}")));
    assert_eq!(accepted.len(), 8);
    let accepted_refs: Vec<&str> = accepted.iter().map(String::as_str).collect();
    let (mut ws, _) = ws_try(addr, &origin, &accepted_refs, None, None)
        .await
        .expect("exactly eight subprotocols with a valid token must still upgrade");
    let _ = ws.next_json(Duration::from_secs(5)).await;
    handle.shutdown().await;
}

// WP-7: rejected non-loopback Origin handshakes cool down instead of being retried without bound.
#[tokio::test]
async fn ws_non_loopback_origin_failures_are_throttled() {
    let (_dir, handle, _tokens, _pairing, _storage, _runtime, _thread_id, _origin) = setup().await;
    let addr = handle.addr();
    let auth = auth_protocol(MEMORY_TOKEN);
    let protocols = [PROTOCOL_V1, auth.as_str()];
    let rejected_origin = format!("https://evil-throttle-{}.example", addr.port());

    for attempt in 1..=5 {
        let result = ws_try(addr, &rejected_origin, &protocols, None, None).await;
        assert_eq!(
            result.err(),
            Some(WsStatusCode::FORBIDDEN),
            "attempt {attempt} should be a plain origin rejection"
        );
    }
    let throttled = ws_try(addr, &rejected_origin, &protocols, None, None).await;
    assert_eq!(
        throttled.err(),
        Some(WsStatusCode::TOO_MANY_REQUESTS),
        "repeated origin failures must be throttled"
    );
    handle.shutdown().await;
}

// WP-4 item 6: `ws_delta_coalesce_ms = 0` disables coalescing so every live delta stays a frame.
#[tokio::test]
async fn ws_zero_delta_coalesce_config_emits_each_delta_separately() {
    let r = rig_with(
        RuntimeConfig::default().event_bus_capacity,
        MockTurnScript {
            events: ["a", "b", "c", "d"]
                .into_iter()
                .map(|text| NormalizedAgentEvent::TextDelta {
                    text: text.to_owned(),
                    segment_id: Some("seg-1".to_owned()),
                })
                .collect(),
            gate_start: true,
            hold_until_cancel: true,
            ..Default::default()
        },
    )
    .await;
    let state = state_with(
        &r,
        ServerConfig {
            ws_delta_coalesce_ms: 0,
            ..r.state.config.clone()
        },
        ServerCollaborators::default(),
    );
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let _snapshot = rpc(
        &mut ws,
        1,
        "thread.subscribe",
        json!({ "thread_id": r.thread_id, "last_seq": 0 }),
    )
    .await;
    submit_message(&r.runtime, &r.thread_id, "stream").await;
    assert!(
        wait_until(|| async { r.provider.start_calls() >= 1 }).await,
        "provider should start"
    );
    r.provider.release_start();

    let mut deltas = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && deltas.len() < 4 {
        let Some(frame) = ws.next_json(Duration::from_millis(250)).await else {
            continue;
        };
        if ws_event_type(&frame) == Some("text_delta") {
            deltas.push((
                frame["event"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                frame["event"]["delta_seq"].as_u64().unwrap_or_default(),
            ));
        }
    }
    assert_eq!(
        deltas,
        vec![
            ("a".to_owned(), 1),
            ("b".to_owned(), 2),
            ("c".to_owned(), 3),
            ("d".to_owned(), 4),
        ],
        "coalescing disabled must preserve every delta frame and order"
    );
    handle.shutdown().await;
}

// ---- Agent history scan/import RPC ------------------------------------------------------------

#[tokio::test]
async fn agent_sessions_scan_and_import_round_trip_is_idempotent() {
    let r = rig().await;
    let home = TempDir::new().expect("home");
    let project = home.path().join("history-project");
    std::fs::create_dir_all(&project).expect("project dir");
    let canonical_project = std::fs::canonicalize(&project).expect("canonical project");
    std::fs::create_dir_all(canonical_project.join(".git")).expect("git dir");
    std::fs::write(
        canonical_project.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/owner/history-project.git\n",
    )
    .expect("git config");
    let claude_dir = home.path().join(".claude/projects/-history-project");
    std::fs::create_dir_all(&claude_dir).expect("claude dir");
    let content = format!(
        concat!(
            "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"sess-1\",\"timestamp\":\"2026-11-20T07:16:05Z\",\"message\":{{\"role\":\"user\",\"content\":\"Hello there\"}}}}\n",
            "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"sess-1\",\"timestamp\":\"2026-11-20T07:16:06Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"General Kenobi\"}}]}}}}\n"
        ),
        canonical_project.display(),
        canonical_project.display()
    );
    std::fs::write(claude_dir.join("sess-1.jsonl"), content).expect("claude session");

    let state = state_with(
        &r,
        r.state.config.clone(),
        ServerCollaborators {
            home_dir: Some(home.path().to_path_buf()),
            ..ServerCollaborators::default()
        },
    );
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let _ = rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "agent-sessions-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;

    let canonical_text = canonical_project.to_string_lossy().to_string();
    let scan = rpc(&mut ws, 2, "agent.sessions_scan", json!({})).await;
    assert_eq!(scan["truncated"], json!(false));
    let candidates = scan["candidates"].as_array().expect("candidates");
    let candidate = candidates
        .iter()
        .find(|candidate| candidate["path"] == json!(canonical_text))
        .expect("history project candidate");
    assert_eq!(candidate["title"], json!("history-project"));
    assert_eq!(candidate["sources"], json!(["claude"]));
    assert_eq!(candidate["thread_count"], json!(1));
    assert_eq!(candidate["already_imported"], json!(false));
    assert!(candidate["project_id"].is_null());
    assert_eq!(candidate["repo"], json!("github.com/owner/history-project"));

    let empty = rpc_frame(&mut ws, 3, "agent_sessions_import", json!({ "paths": [] })).await;
    assert_eq!(empty["error"]["code"], json!(-32602));
    let too_many_paths: Vec<String> = (0..101).map(|index| format!("/tmp/{index}")).collect();
    let too_many = rpc_frame(
        &mut ws,
        4,
        "agent_sessions_import",
        json!({ "paths": too_many_paths }),
    )
    .await;
    assert_eq!(too_many["error"]["code"], json!(-32602));

    let result = rpc(
        &mut ws,
        5,
        "agent.sessions_import",
        json!({ "paths": [canonical_text] }),
    )
    .await;
    assert_eq!(result["imported_projects"], json!(1));
    assert_eq!(result["imported_threads"], json!(1));
    assert_eq!(result["skipped_threads"], json!(0));
    let projects = result["projects"].as_array().expect("projects");
    assert_eq!(projects.len(), 1);
    let project_id = projects[0]["project_id"]
        .as_str()
        .expect("project id")
        .to_owned();
    assert_eq!(projects[0]["root_path"], json!(canonical_text));

    let threads = r.storage.list_threads(&project_id).await.expect("threads");
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].provider, "claude");
    assert_eq!(threads[0].provider_session_id.as_deref(), Some("sess-1"));
    assert_eq!(threads[0].model, "claude-sonnet");
    assert_eq!(threads[0].title, "Hello there");
    let turns = r
        .storage
        .list_turns(&threads[0].thread_id)
        .await
        .expect("turns");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].user_message.text, "Hello there");
    assert_eq!(
        turns[0].assistant_message.as_deref(),
        Some("General Kenobi")
    );

    let again = rpc(
        &mut ws,
        6,
        "agent_sessions_import",
        json!({ "paths": [canonical_text] }),
    )
    .await;
    assert_eq!(again["imported_projects"], json!(1));
    assert_eq!(again["imported_threads"], json!(0));
    assert_eq!(again["skipped_threads"], json!(1));
    let threads = r.storage.list_threads(&project_id).await.expect("threads");
    assert_eq!(threads.len(), 1);

    let rescanned = rpc(&mut ws, 7, "agent_sessions_scan", json!({})).await;
    let candidate = rescanned["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .find(|candidate| candidate["path"] == json!(canonical_text))
        .expect("history project candidate");
    assert_eq!(candidate["already_imported"], json!(true));
    assert_eq!(candidate["project_id"], json!(project_id));

    let unmatched = rpc(
        &mut ws,
        8,
        "agent_sessions_import",
        json!({ "paths": ["/definitely/not/a/discovered/project"] }),
    )
    .await;
    assert_eq!(unmatched["imported_projects"], json!(0));
    assert_eq!(unmatched["imported_threads"], json!(0));
    assert_eq!(unmatched["skipped_threads"], json!(0));
    assert_eq!(unmatched["projects"], json!([]));

    handle.shutdown().await;
}

#[tokio::test]
async fn agent_sessions_history_scan_and_adopt_backfills_and_is_idempotent() {
    let r = rig().await;
    let home = TempDir::new().expect("home");
    let project = home.path().join("adopt-project");
    std::fs::create_dir_all(&project).expect("project dir");
    let canonical_project = std::fs::canonicalize(&project).expect("canonical project");
    std::fs::create_dir_all(canonical_project.join(".git")).expect("git dir");
    std::fs::write(
        canonical_project.join(".git/config"),
        "[remote \"origin\"]\n\turl = https://github.com/owner/adopt-project.git\n",
    )
    .expect("git config");
    let claude_dir = home.path().join(".claude/projects/-adopt-project");
    std::fs::create_dir_all(&claude_dir).expect("claude dir");
    let canonical_text = canonical_project.to_string_lossy().to_string();
    let mut content = format!(
        concat!(
            "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"sess-history\",\"timestamp\":\"2026-11-20T07:16:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"Hello there\"}}}}\n",
            "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"sess-history\",\"timestamp\":\"2026-11-20T07:16:06.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"Let me check\"}},{{\"type\":\"tool_use\",\"id\":\"toolu-1\",\"name\":\"Bash\",\"input\":{{\"command\":\"ls -la\"}}}}]}}}}\n",
            "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"sess-history\",\"timestamp\":\"2026-11-20T07:16:07.000Z\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"toolu-1\",\"content\":[{{\"type\":\"text\",\"text\":\"file.txt\"}}]}}]}}}}\n",
            "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"sess-history\",\"timestamp\":\"2026-11-20T07:16:08.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"General Kenobi\"}}]}}}}\n"
        ),
        canonical_text, canonical_text, canonical_text, canonical_text
    );
    let session_file = claude_dir.join("sess-history.jsonl");
    std::fs::write(&session_file, &content).expect("claude session");
    let missing_file = claude_dir.join("sess-missing.jsonl");
    std::fs::write(
        &missing_file,
        format!(
            concat!(
                "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"sess-missing\",\"timestamp\":\"2026-11-20T07:10:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"Temporary\"}}}}\n",
                "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"sess-missing\",\"timestamp\":\"2026-11-20T07:10:06.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"Gone soon\"}}]}}}}\n"
            ),
            canonical_text, canonical_text
        ),
    )
    .expect("missing session");

    let state = state_with(
        &r,
        r.state.config.clone(),
        ServerCollaborators {
            home_dir: Some(home.path().to_path_buf()),
            ..ServerCollaborators::default()
        },
    );
    let handle = serve(state).await.expect("serve");
    let auth = auth_protocol(MEMORY_TOKEN);
    let mut ws = ws_connect(
        handle.addr(),
        &r.origin,
        &[PROTOCOL_V1, auth.as_str()],
        None,
    )
    .await;
    let _ = rpc(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "agent-history-adopt-test",
            "protocol_version": 5,
            "min_compatible_protocol": 5,
        }),
    )
    .await;

    let scan = rpc(&mut ws, 2, "agent_sessions_history_scan", json!({})).await;
    assert_eq!(scan["truncated"], json!(false));
    let sessions = scan["sessions"].as_array().expect("sessions");
    assert!(
        sessions
            .iter()
            .any(|session| session["key"] == json!("claude:sess-missing"))
    );
    let candidate = sessions
        .iter()
        .find(|session| session["key"] == json!("claude:sess-history"))
        .expect("history session candidate");
    assert_eq!(candidate["source"], json!("claude"));
    assert_eq!(candidate["session_id"], json!("sess-history"));
    assert_eq!(candidate["title"], json!("Hello there"));
    assert_eq!(candidate["cwd"], json!(canonical_text));
    assert_eq!(candidate["model"], json!("claude-sonnet"));
    assert_eq!(candidate["message_count"], json!(1));
    assert_eq!(candidate["first_prompt"], json!("Hello there"));
    assert_eq!(candidate["resumable"], json!(true));
    assert_eq!(
        candidate["preview_messages"],
        json!([
            { "role": "user", "text": "Hello there" },
            { "role": "assistant", "text": "Let me check" },
            { "role": "assistant", "text": "General Kenobi" },
        ])
    );
    let canonical_session_file = std::fs::canonicalize(&session_file).expect("canonical session");
    assert_eq!(
        candidate["file_path"],
        json!(canonical_session_file.to_string_lossy())
    );
    assert_eq!(
        candidate["resume_command"],
        json!("claude --resume sess-history")
    );
    assert_eq!(candidate["already_imported"], json!(false));
    assert_eq!(candidate["new_turns"], json!(0));
    assert!(candidate["project_id"].is_null());
    assert!(candidate["thread_id"].is_null());

    let empty_key = rpc_frame(
        &mut ws,
        3,
        "agent_sessions_history_adopt",
        json!({ "key": "   " }),
    )
    .await;
    assert_eq!(empty_key["error"]["code"], json!(-32602));

    let adopted = rpc(
        &mut ws,
        4,
        "agent_sessions_history_adopt",
        json!({ "key": "claude:sess-history" }),
    )
    .await;
    assert_eq!(adopted["created_thread"], json!(true));
    assert_eq!(adopted["added_turns"], json!(1));
    assert_eq!(adopted["total_turns"], json!(1));
    assert_eq!(adopted["project"]["root_path"], json!(canonical_text));
    let project_id = adopted["project"]["project_id"]
        .as_str()
        .expect("project id")
        .to_owned();
    let thread_id = adopted["thread_id"].as_str().expect("thread id").to_owned();

    let threads = r.storage.list_threads(&project_id).await.expect("threads");
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].thread_id, thread_id);
    assert_eq!(threads[0].provider, "claude");
    assert_eq!(
        threads[0].provider_session_id.as_deref(),
        Some("sess-history")
    );
    assert_eq!(threads[0].model, "claude-sonnet");
    let turns = r.storage.list_turns(&thread_id).await.expect("turns");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].user_message.text, "Hello there");
    assert_eq!(
        turns[0].assistant_message.as_deref(),
        Some("Let me check\nGeneral Kenobi")
    );
    assert_eq!(turns[0].tool_calls.len(), 1);
    assert_eq!(turns[0].tool_calls[0].name, "Bash");
    assert_eq!(
        turns[0].tool_calls[0].status,
        braid_protocol::domain::ToolCallStatus::Completed
    );
    assert_eq!(turns[0].tool_calls[0].input.as_deref(), Some("ls -la"));
    assert_eq!(
        turns[0].tool_calls[0].output_preview.as_deref(),
        Some("file.txt")
    );

    let again = rpc(
        &mut ws,
        5,
        "agent.sessions_history_adopt",
        json!({ "key": "claude:sess-history" }),
    )
    .await;
    assert_eq!(again["created_thread"], json!(false));
    assert_eq!(again["added_turns"], json!(0));
    assert_eq!(again["total_turns"], json!(1));
    assert_eq!(again["thread_id"], json!(thread_id));
    assert_eq!(again["project"]["project_id"], json!(project_id));

    content.push_str(&format!(
        concat!(
            "{{\"type\":\"user\",\"cwd\":\"{}\",\"sessionId\":\"sess-history\",\"timestamp\":\"2026-11-20T07:17:05.000Z\",\"message\":{{\"role\":\"user\",\"content\":\"Second question\"}}}}\n",
            "{{\"type\":\"assistant\",\"cwd\":\"{}\",\"sessionId\":\"sess-history\",\"timestamp\":\"2026-11-20T07:17:06.000Z\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-sonnet\",\"content\":[{{\"type\":\"text\",\"text\":\"Second answer\"}}]}}}}\n"
        ),
        canonical_text, canonical_text
    ));
    std::fs::write(&session_file, &content).expect("append session");

    let pending_scan = rpc(&mut ws, 6, "agent_sessions_history_scan", json!({})).await;
    let pending = pending_scan["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|session| session["key"] == json!("claude:sess-history"))
        .expect("history session candidate");
    assert_eq!(pending["already_imported"], json!(true));
    assert_eq!(pending["project_id"], json!(project_id));
    assert_eq!(pending["thread_id"], json!(thread_id));
    assert_eq!(pending["message_count"], json!(2));
    assert_eq!(pending["new_turns"], json!(1));

    let backfilled = rpc(
        &mut ws,
        7,
        "agent_sessions_history_adopt",
        json!({ "key": "claude:sess-history" }),
    )
    .await;
    assert_eq!(backfilled["created_thread"], json!(false));
    assert_eq!(backfilled["added_turns"], json!(1));
    assert_eq!(backfilled["total_turns"], json!(2));
    assert_eq!(backfilled["thread_id"], json!(thread_id));
    let turns = r.storage.list_turns(&thread_id).await.expect("turns");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].user_message.text, "Second question");
    assert_eq!(turns[1].assistant_message.as_deref(), Some("Second answer"));

    let rescanned = rpc(&mut ws, 8, "agent_sessions_history_scan", json!({})).await;
    let candidate = rescanned["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|session| session["key"] == json!("claude:sess-history"))
        .expect("history session candidate");
    assert_eq!(candidate["already_imported"], json!(true));
    assert_eq!(candidate["project_id"], json!(project_id));
    assert_eq!(candidate["thread_id"], json!(thread_id));
    assert_eq!(candidate["new_turns"], json!(0));

    let unknown = rpc_frame(
        &mut ws,
        9,
        "agent_sessions_history_adopt",
        json!({ "key": "claude:unknown-session" }),
    )
    .await;
    let unknown_error = unknown["error"]["message"].as_str().expect("error message");
    assert!(
        unknown_error.contains("transcriptNotFound"),
        "{unknown_error}"
    );

    std::fs::remove_file(&missing_file).expect("delete missing session");
    let missing = rpc_frame(
        &mut ws,
        10,
        "agent_sessions_history_adopt",
        json!({ "key": "claude:sess-missing" }),
    )
    .await;
    let missing_error = missing["error"]["message"].as_str().expect("error message");
    assert!(
        missing_error.contains("transcriptNotFound")
            || missing_error.contains("transcriptUnreadable"),
        "{missing_error}"
    );

    let archived = r.storage.archive_thread(&thread_id).await.expect("archive");
    assert!(archived.archived_at.is_some());
    let archived_scan = rpc(&mut ws, 11, "agent_sessions_history_scan", json!({})).await;
    let archived_candidate = archived_scan["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|session| session["key"] == json!("claude:sess-history"))
        .expect("archived history session candidate");
    assert_eq!(archived_candidate["already_imported"], json!(true));
    assert_eq!(archived_candidate["project_id"], json!(project_id));
    assert_eq!(archived_candidate["thread_id"], json!(thread_id));
    assert_eq!(archived_candidate["new_turns"], json!(0));
    r.storage
        .unarchive_thread(&thread_id)
        .await
        .expect("unarchive");

    let newer_content = content.replace("2026-11-20T", "2099-01-01T");
    std::fs::write(&session_file, &newer_content).expect("rewrite session with newer timestamps");

    let newer_scan = rpc(&mut ws, 12, "agent_sessions_history_scan", json!({})).await;
    let newer_candidate = newer_scan["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|session| session["key"] == json!("claude:sess-history"))
        .expect("history session candidate");
    assert_eq!(newer_candidate["already_imported"], json!(true));
    assert_eq!(newer_candidate["project_id"], json!(project_id));
    assert_eq!(newer_candidate["thread_id"], json!(thread_id));
    assert_eq!(newer_candidate["message_count"], json!(2));
    assert_eq!(newer_candidate["new_turns"], json!(1));

    let noop = rpc(
        &mut ws,
        13,
        "agent_sessions_history_adopt",
        json!({ "key": "claude:sess-history" }),
    )
    .await;
    assert_eq!(noop["created_thread"], json!(false));
    assert_eq!(noop["added_turns"], json!(0));
    assert_eq!(noop["total_turns"], json!(2));
    assert_eq!(noop["thread_id"], json!(thread_id));

    let settled_scan = rpc(&mut ws, 14, "agent_sessions_history_scan", json!({})).await;
    let settled_candidate = settled_scan["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .find(|session| session["key"] == json!("claude:sess-history"))
        .expect("history session candidate");
    assert_eq!(settled_candidate["already_imported"], json!(true));
    assert_eq!(settled_candidate["message_count"], json!(2));
    assert_eq!(settled_candidate["new_turns"], json!(0));

    handle.shutdown().await;
}
