//! Behavior coverage for the three-channel HTTP/WS server surface: compressed paginated diffs,
//! workspace PTYs, attachments and Quick Actions.
//! Traceability: REQ-001/AC-001, REQ-006/AC-010, REQ-007/AC-012, REQ-008/AC-013.
//! Every case drives the public listener, HTTP bodies or WebSocket frames only.

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_git::{
    GitDiffService, GitWorkspace, GitWorkspaceConfig, WorkspaceWatcher, WorkspaceWatcherConfig,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, InteractionMode,
    PermissionMode, WorkspaceMode,
};
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus, ThreadCreateParams};
use braid_pty::{PtyManager, PtyManagerConfig};
use braid_server::{
    ServerCollaborators, ServerConfig, ServerHandle, ServerState, build_router, serve,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::http::{
    HeaderMap as WsHeaderMap, Request as WsRequest, StatusCode as WsStatus,
};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const V1: &str = "braid.v1";
const ORIGIN: &str = "http://localhost:5173";
const FOREIGN_ORIGIN: &str = "https://evil.example";
const MIB: usize = 1024 * 1024;
const MAX_ATTACHMENT: usize = 10 * MIB;
const MAX_PTY_SESSIONS: usize = 16;

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Rig {
    _dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    runtime: RuntimeHandle,
    handle: ServerHandle,
    project_id: String,
    main_thread_id: String,
    main_workspace_id: String,
    origin: String,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

fn envelope(id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: id.to_owned(),
        command,
    }
}

async fn wait_for<F, Fut>(mut predicate: F, wait: Duration) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

async fn create_thread(
    storage: &Storage,
    runtime: &RuntimeHandle,
    project_id: &str,
    title: &str,
    mode: Option<WorkspaceMode>,
) -> (String, String) {
    let response = runtime
        .submit(envelope(
            &format!("create-{title}-{}", now_ms()),
            Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: title.to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: mode,
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("thread create should be accepted");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let workspace_id = storage
        .get_thread(&thread_id)
        .await
        .expect("read thread")
        .expect("thread exists")
        .workspace_id;
    (thread_id, workspace_id)
}

async fn new_rig(root: &Path, script: MockTurnScript) -> Rig {
    let dir = TempDir::new().expect("temp data dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let identity =
        HostIdentity::load_or_create(&dir.path().join("host.json")).expect("host identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    provider.queue_turn(script);
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));

    // One set of real adapters is shared by the turn runtime and the HTTP/WS listener, so a
    // worktree, checkpoint, Quick Action or PTY observed over the wire is the real port's result.
    let trust_store_path = dir.path().join("trusted_actions.json");
    let pty = Arc::new(PtyManager::new(PtyManagerConfig {
        max_sessions: MAX_PTY_SESSIONS,
        ..PtyManagerConfig::default()
    }));
    let ports = RuntimePorts {
        git: Arc::new(GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: dir.path().join("worktrees"),
            previous_worktrees_roots: Vec::new(),
        })),
        watcher: Arc::new(WorkspaceWatcher::new(WorkspaceWatcherConfig {
            max_watchers: 8,
        })),
        quick_action: pty.clone(),
        ..RuntimePorts::default()
    };
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            trust_store_path: trust_store_path.clone(),
            ..RuntimeConfig::default()
        },
        ports.clone(),
    )
    .await
    .expect("runtime spawns");
    let project = storage
        .create_project("Channel Rig", root.to_str().expect("utf8 root"), "main")
        .await
        .expect("project created");
    let (main_thread_id, main_workspace_id) =
        create_thread(&storage, &runtime, &project.project_id, "main-thread", None).await;

    let mut config = ServerConfig::loopback();
    config.bind = "127.0.0.1:0".parse().expect("loopback bind");
    config.allowed_origins = vec![ORIGIN.to_owned()];
    let collaborators = ServerCollaborators {
        pty: pty.clone(),
        diff: GitDiffService::new(),
        ports: ports.clone(),
        trust_store_path,
        ..ServerCollaborators::default()
    };
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens,
        pairing,
        blobs,
        runtime.clone(),
        providers,
        identity,
        config,
        collaborators,
    );
    let handle = serve(state.clone()).await.expect("listener starts");
    Rig {
        _dir: dir,
        state,
        storage,
        runtime,
        handle,
        project_id: project.project_id,
        main_thread_id,
        main_workspace_id,
        origin: ORIGIN.to_owned(),
    }
}

fn req(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .expect("request")
}

fn bearer(mut request: Request<Body>, token: &str) -> Request<Body> {
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).expect("bearer header"),
    );
    request
}

async fn http(state: &Arc<ServerState>, request: Request<Body>) -> axum::response::Response<Body> {
    let mut request = request;
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds")
}

async fn response_json(response: axum::response::Response<Body>) -> (StatusCode, HeaderMap, Value) {
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, body)
}

fn assert_error(status: StatusCode, body: &Value, code: &str, label: &str) {
    assert!(
        status.is_client_error(),
        "{label}: expected a 4xx, got {status}: {body}"
    );
    assert_eq!(body["code"], json!(code), "{label}: {body}");
}

async fn ws_try(
    addr: SocketAddr,
    path: &str,
    origin: &str,
    protocols: &[&str],
    cookie: Option<&str>,
    query: Option<&str>,
) -> Result<(Ws, WsHeaderMap), WsStatus> {
    let mut uri = format!("ws://{addr}{path}");
    if let Some(query) = query {
        uri.push('?');
        uri.push_str(query);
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
    if let Some(cookie) = cookie {
        builder = builder.header("Cookie", format!("braid_session={cookie}"));
    }
    match connect_async(builder.body(()).expect("handshake request")).await {
        Ok((ws, response)) => Ok((ws, response.headers().clone())),
        Err(WsError::Http(response)) => Err(response.status()),
        Err(error) => panic!("unexpected WS failure: {error}"),
    }
}

struct Rpc {
    ws: Ws,
    events: Vec<Value>,
}

impl Rpc {
    fn new(ws: Ws) -> Self {
        Self {
            ws,
            events: Vec::new(),
        }
    }

    async fn next(&mut self, wait: Duration) -> Option<Value> {
        let frame = timeout(wait, self.ws.next()).await.ok()??.ok()?;
        let text = match frame {
            WsMessage::Text(text) => text.to_string(),
            WsMessage::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            _ => return None,
        };
        serde_json::from_str(&text).ok()
    }

    async fn call_frame(&mut self, id: u64, method: &str, params: Value) -> Value {
        let frame = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.ws
            .send(WsMessage::Text(frame.to_string().into()))
            .await
            .expect("send rpc");
        loop {
            let value = self
                .next(Duration::from_secs(10))
                .await
                .expect("an rpc frame arrives");
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                return value;
            }
            self.events.push(value);
        }
    }

    async fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        let frame = self.call_frame(id, method, params).await;
        assert!(
            frame.get("error").is_none(),
            "{method} must succeed: {frame}"
        );
        frame.get("result").cloned().unwrap_or(Value::Null)
    }

    async fn wait_event<F>(&mut self, wait: Duration, matches: F) -> bool
    where
        F: Fn(&Value) -> bool,
    {
        if let Some(index) = self.events.iter().position(&matches) {
            self.events.remove(index);
            return true;
        }
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            let Some(value) = self.next(Duration::from_millis(200)).await else {
                continue;
            };
            if matches(&value) {
                return true;
            }
            if value.get("method").and_then(Value::as_str) == Some("braid.event") {
                self.events.push(value);
            }
        }
        false
    }
}

async fn rpc_connect(rig: &Rig) -> Rpc {
    let auth = format!("auth.{TOKEN}");
    let (ws, _) = ws_try(
        rig.handle.addr(),
        "/ws/rpc",
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await
    .expect("rpc upgrade");
    let mut client = Rpc::new(ws);
    let _ = client.next(Duration::from_millis(200)).await;
    client
}

async fn patch_auto_worktree(rig: &Rig, enabled: bool) {
    let body = json!({ "auto_worktree": enabled }).to_string();
    let request = Request::builder()
        .method("PATCH")
        .uri(format!("/api/projects/{}", rig.project_id))
        .header("content-type", "application/json")
        .body(Body::from(body))
        .expect("patch request");
    let (status, _, value) = response_json(http(&rig.state, bearer(request, TOKEN)).await).await;
    assert_eq!(status, StatusCode::OK, "patch must succeed: {value}");
    assert_eq!(value["auto_worktree"], json!(enabled));
}

fn multipart(
    thread_id: &str,
    name: &str,
    mime: &str,
    bytes: Vec<u8>,
    preamble_bytes: usize,
) -> (Body, String) {
    let boundary = "braid-test-boundary-7f3a";
    let mut body = vec![b'x'; preamble_bytes];
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"thread_id\"\r\n\r\n{thread_id}\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\
             Content-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (
        Body::from(body),
        format!("multipart/form-data; boundary={boundary}"),
    )
}

async fn upload(
    rig: &Rig,
    thread_id: &str,
    name: &str,
    mime: &str,
    bytes: Vec<u8>,
    preamble_bytes: usize,
) -> (StatusCode, Value) {
    let (body, content_type) = multipart(thread_id, name, mime, bytes, preamble_bytes);
    let request = Request::builder()
        .method("POST")
        .uri("/api/attachments")
        .header("content-type", content_type)
        .body(body)
        .expect("upload request");
    let (status, _, value) = response_json(http(&rig.state, bearer(request, TOKEN)).await).await;
    (status, value)
}

fn png_bytes(len: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    bytes[..8].copy_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    bytes
}

async fn pty_sessions(rig: &Rig, workspace_id: &str) -> (StatusCode, Value) {
    let (status, _, value) = response_json(
        http(
            &rig.state,
            bearer(
                req("GET", &format!("/api/workspaces/{workspace_id}/pty")),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    (status, value)
}

async fn create_pty(rig: &Rig, workspace_id: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/workspaces/{workspace_id}/pty"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("create pty request");
    let (status, _, body) = response_json(http(&rig.state, bearer(request, TOKEN)).await).await;
    (status, body)
}

async fn wait_pty_status(rig: &Rig, workspace_id: &str, session_id: &str, expected: &str) -> bool {
    wait_for(
        || async {
            let (status, body) = pty_sessions(rig, workspace_id).await;
            status == StatusCode::OK
                && body["sessions"].as_array().is_some_and(|sessions| {
                    sessions.iter().any(|session| {
                        session["session_id"] == json!(session_id)
                            && session["status"] == json!(expected)
                    })
                })
        },
        Duration::from_secs(8),
    )
    .await
}

async fn delete_pty(rig: &Rig, session_id: &str) -> StatusCode {
    http(
        &rig.state,
        bearer(req("DELETE", &format!("/api/pty/{session_id}")), TOKEN),
    )
    .await
    .status()
}

struct GitRepo {
    _dir: TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl GitRepo {
    fn init(_tag: &str) -> Self {
        let dir = TempDir::new().expect("temp git fixture");
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("repo dir");
        std::fs::create_dir_all(&home).expect("git home");
        let repo = Self {
            _dir: dir,
            root,
            home,
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn git(&self, args: &[&str]) -> Output {
        Process::new("git")
            .args([
                "-c",
                "user.name=Braid Test",
                "-c",
                "user.email=test@braid.local",
            ])
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("global.gitconfig"))
            .env("HOME", &self.home)
            .output()
            .expect("spawn git")
    }

    fn git_ok(&self, args: &[&str]) {
        let output = self.git(args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, content).expect("write file");
    }

    fn commit(&self, message: &str) {
        self.git_ok(&["add", "-A"]);
        self.git_ok(&["commit", "-q", "-m", message]);
    }
}

// AC-012: a >10,000-line multi-file diff is compressed on the wire, returns whole without a
// limit, still pages on an explicit limit with stable cursors, and rejects injection/conflict/
// pagination inputs with structured 4xx errors.
#[tokio::test]
async fn diff_is_compressed_paginated_and_validates_every_parameter() {
    let repo = GitRepo::init("diff");
    for index in 0..3 {
        let base: String = (0..4000)
            .map(|line| format!("base {index} {line}\n"))
            .collect();
        repo.write(&format!("f{index}.txt"), &base);
    }
    repo.commit("base");
    let rig = new_rig(&repo.root, MockTurnScript::default()).await;
    patch_auto_worktree(&rig, true).await;
    let (thread_id, workspace_id) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "diff-thread",
        Some(WorkspaceMode::Worktree),
    )
    .await;

    let (status, _, workspaces) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!("/api/projects/{}/workspaces", rig.project_id),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let entry = workspaces["workspaces"]
        .as_array()
        .expect("workspaces array")
        .iter()
        .find(|item| item["workspace_id"] == json!(workspace_id))
        .expect("worktree workspace is listed")
        .clone();
    let worktree = PathBuf::from(entry["worktree_path"].as_str().expect("worktree path"));
    assert!(worktree.is_dir(), "the worktree must exist on disk");
    for index in 0..3 {
        let path = worktree.join(format!("f{index}.txt"));
        let mut content = std::fs::read_to_string(&path).expect("read worktree file");
        content.push_str(
            &(0..4000)
                .map(|line| format!("+added {index} {line}\n"))
                .collect::<String>(),
        );
        std::fs::write(path, content).expect("append worktree lines");
    }

    let base = format!(
        "/api/projects/{}/diff?workspace_id={workspace_id}",
        rig.project_id
    );
    let mut compressed = bearer(req("GET", &base), TOKEN);
    compressed
        .headers_mut()
        .insert("accept-encoding", HeaderValue::from_static("gzip"));
    let compressed = http(&rig.state, compressed).await;
    assert_eq!(compressed.status(), StatusCode::OK);
    assert!(
        compressed
            .headers()
            .get("content-encoding")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("gzip")),
        "a gzip client must receive a gzip-encoded diff"
    );
    let wire = to_bytes(compressed.into_body(), usize::MAX)
        .await
        .expect("gzip body");
    assert_eq!(&wire[..2], &[0x1f, 0x8b], "gzip magic bytes");
    assert!(
        wire.len() < 100_000,
        "12,000 repeated diff lines must compress substantially: {} bytes",
        wire.len()
    );

    let (_, _, first) =
        response_json(http(&rig.state, bearer(req("GET", &base), TOKEN)).await).await;
    assert_eq!(first["files"].as_array().map(Vec::len), Some(3));
    let first_patches = first["patches"].as_array().expect("first patch page");
    assert!(
        first_patches
            .iter()
            .any(|patch| patch["path"] == json!("f0.txt")
                && patch["patch"]
                    .as_str()
                    .is_some_and(|text| text.contains("+added 0 0"))),
        "the first page must carry accurate added lines: {first}"
    );
    assert_eq!(
        first["has_more"],
        json!(false),
        "an omitted limit returns the whole diff in one response"
    );
    assert!(
        first["next_cursor"].is_null(),
        "a whole-diff response carries no continuation cursor"
    );
    assert_eq!(
        first["files"].as_array().map(Vec::len),
        Some(3),
        "the whole diff carries every changed file"
    );
    assert_eq!(first["total_files"], json!(3));

    // An explicit limit above one hundred is a legal page size instead of a validation error, so
    // a caller can still ask for a single large page.
    let (status, _, large) = response_json(
        http(
            &rig.state,
            bearer(req("GET", &format!("{base}&limit=101")), TOKEN),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "limit=101 stays a legal page size");
    assert_eq!(large["files"].as_array().map(Vec::len), Some(3));
    assert_eq!(large["has_more"], json!(false));

    // The session card reads only totals and asks for no patches: the same page then keeps its
    // whole-diff totals and file summaries while rendering no patch body at all.
    let (_, _, summary) = response_json(
        http(
            &rig.state,
            bearer(req("GET", &format!("{base}&include_patches=false")), TOKEN),
        )
        .await,
    )
    .await;
    assert!(
        summary["patches"].as_array().is_some_and(Vec::is_empty),
        "include_patches=false must render no patch body: {summary}"
    );
    assert_eq!(summary["files"].as_array().map(Vec::len), Some(3));
    assert_eq!(summary["total_files"], first["total_files"]);
    assert_eq!(summary["total_additions"], first["total_additions"]);
    assert_eq!(summary["total_deletions"], first["total_deletions"]);

    // A two-file limit makes the file-based pagination observable over the same wire surface.
    let paged = format!(
        "/api/projects/{}/diff?workspace_id={workspace_id}&limit=2",
        rig.project_id
    );
    let (_, _, first_page) =
        response_json(http(&rig.state, bearer(req("GET", &paged), TOKEN)).await).await;
    assert_eq!(first_page["files"].as_array().map(Vec::len), Some(2));
    assert_eq!(first_page["has_more"], json!(true));
    let cursor = first_page["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_owned();
    let (_, _, second) = response_json(
        http(
            &rig.state,
            bearer(req("GET", &format!("{paged}&cursor={cursor}")), TOKEN),
        )
        .await,
    )
    .await;
    assert_eq!(second["files"].as_array().map(Vec::len), Some(1));
    assert!(
        second["next_cursor"].is_null(),
        "the last page ends pagination"
    );
    assert!(
        second["patches"]
            .as_array()
            .expect("second patch page")
            .iter()
            .any(|patch| patch["patch"]
                .as_str()
                .is_some_and(|text| text.contains("+added"))),
        "later pages must remain accurate"
    );

    let (_, _, filtered) = response_json(
        http(
            &rig.state,
            bearer(req("GET", &format!("{base}&file_path=f1.txt")), TOKEN),
        )
        .await,
    )
    .await;
    assert!(
        filtered["files"]
            .as_array()
            .is_some_and(|files| files.len() == 1 && files[0]["path"] == json!("f1.txt")),
        "file_path must filter the diff: {filtered}"
    );

    // Every rejected input keeps a structured 4xx. An absolute path is a syntactically valid
    // ref-like that resolves to no commit, so the wire reports not_found rather than a
    // validation failure; the other patterns are rejected before Git is consulted.
    for (key, value, code) in [
        ("base_ref", "-x", "validation_failed"),
        ("base_ref", "..", "validation_failed"),
        ("base_ref", "/etc/passwd", "not_found"),
        ("base_ref", "%00", "validation_failed"),
        ("file_path", "-x", "validation_failed"),
        ("file_path", "..", "validation_failed"),
        ("file_path", "%2Fetc%2Fpasswd", "validation_failed"),
        ("file_path", "%00", "validation_failed"),
        ("cursor", "not-a-number", "validation_failed"),
        ("limit", "0", "validation_failed"),
        ("limit", "-1", "validation_failed"),
        ("limit", "sometimes", "validation_failed"),
        ("include_patches", "sometimes", "validation_failed"),
    ] {
        let (status, _, body) = response_json(
            http(
                &rig.state,
                bearer(req("GET", &format!("{base}&{key}={value}")), TOKEN),
            )
            .await,
        )
        .await;
        assert_error(status, &body, code, &format!("{key}={value}"));
    }

    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!("{base}&base_ref=HEAD&checkpoint_id=checkpoint-x"),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_error(
        status,
        &body,
        "validation_failed",
        "base_ref + checkpoint_id",
    );

    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req("GET", &format!("{base}&checkpoint_id=foreign-checkpoint")),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_error(status, &body, "not_found", "foreign checkpoint");

    let plain_dir = TempDir::new().expect("non-git project root");
    let plain = new_rig(plain_dir.path(), MockTurnScript::default()).await;
    let (status, _, body) = response_json(
        http(
            &plain.state,
            bearer(
                req(
                    "GET",
                    &format!(
                        "/api/projects/{}/diff?workspace_id={}",
                        plain.project_id, plain.main_workspace_id
                    ),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_error(status, &body, "git_unavailable", "non-Git project");

    let mut rpc = rpc_connect(&rig).await;
    let submitted = rpc
        .call(
            1,
            "message_submit",
            json!({
                "thread_id": thread_id,
                "message": { "text": "capture a checkpoint", "attachments": [] },
                "dispatch_mode": "start_immediately",
                "delivery_intent": "auto",
                "provider": null,
                "model": null,
                "reasoning_effort": null,
            }),
        )
        .await;
    assert_eq!(submitted["status"], json!("accepted"));
    let checkpoint_id = {
        let mut found = None;
        for _ in 0..40 {
            let (status, _, body) = response_json(
                http(
                    &rig.state,
                    bearer(
                        req("GET", &format!("/api/threads/{thread_id}/checkpoints")),
                        TOKEN,
                    ),
                )
                .await,
            )
            .await;
            if status == StatusCode::OK
                && let Some(id) = body["checkpoints"]
                    .as_array()
                    .and_then(|list| list.first())
                    .and_then(|item| item["checkpoint_id"].as_str())
            {
                found = Some(id.to_owned());
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        found.expect("a completed turn must create a checkpoint")
    };

    let cleaned = rpc
        .call(
            2,
            "workspace_clean",
            json!({
                "project_id": rig.project_id,
                "workspace_id": workspace_id,
                "force": true,
            }),
        )
        .await;
    assert!(
        cleaned["status"] == json!("accepted")
            || cleaned["workspace"]["status"] == json!("cleaned"),
        "workspace clean must succeed: {cleaned}"
    );
    assert!(
        !worktree.exists(),
        "clean must remove the worktree directory"
    );

    let (status, _, body) =
        response_json(http(&rig.state, bearer(req("GET", &base), TOKEN)).await).await;
    assert_error(
        status,
        &body,
        "invalid_state",
        "live diff on cleaned workspace",
    );
    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req("GET", &format!("{base}&checkpoint_id={checkpoint_id}")),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "historical checkpoint diffs must survive cleanup: {body}"
    );
    assert!(body["files"].is_array() && body["patches"].is_array());
    rig.handle.shutdown().await;
    plain.handle.shutdown().await;
}

async fn read_pty_until_exit(ws: &mut Ws, wait: Duration) -> (Vec<u8>, Option<i32>, bool) {
    let deadline = Instant::now() + wait;
    let mut bytes = Vec::new();
    let mut exit_code = None;
    let mut clean_close = false;
    while Instant::now() < deadline {
        let frame = match timeout(Duration::from_millis(500), ws.next()).await {
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => continue,
        };
        match frame {
            WsMessage::Binary(chunk) => bytes.extend_from_slice(&chunk),
            WsMessage::Text(text) => {
                if let Ok(value) = serde_json::from_str::<Value>(&text)
                    && value["type"] == json!("exit")
                {
                    exit_code = value["exit_code"].as_i64().map(|code| code as i32);
                }
            }
            WsMessage::Close(frame) => {
                clean_close = frame
                    .map(|frame| frame.code == CloseCode::Normal)
                    .unwrap_or(true);
                break;
            }
            _ => {}
        }
    }
    (bytes, exit_code, clean_close)
}

// AC-010: PTY REST listing/creation/deletion and /ws/pty authentication, exit replay and typed
// control frames all behave through the public wire surface.
#[cfg(unix)]
#[tokio::test]
async fn pty_rest_ws_auth_replay_and_control_frames() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let workspace = rig.main_workspace_id.clone();

    let (status, body) = pty_sessions(&rig, "unknown-workspace").await;
    assert_error(
        status,
        &body,
        "not_found",
        "list PTYs for missing workspace",
    );
    let (status, body) = pty_sessions(&rig, &workspace).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["sessions"].is_array());

    let request = Request::builder()
        .method("POST")
        .uri("/api/workspaces/unknown-workspace/pty")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "workspace_id": "unknown-workspace" }).to_string(),
        ))
        .expect("create request");
    let (status, _, body) = response_json(http(&rig.state, bearer(request, TOKEN)).await).await;
    assert_error(
        status,
        &body,
        "not_found",
        "create PTY on missing workspace",
    );

    for cols in [0u16, 501] {
        let (status, body) = create_pty(
            &rig,
            &workspace,
            json!({ "workspace_id": workspace, "cols": cols }),
        )
        .await;
        assert_error(status, &body, "validation_failed", &format!("cols={cols}"));
    }
    for rows in [0u16, 201] {
        let (status, body) = create_pty(
            &rig,
            &workspace,
            json!({ "workspace_id": workspace, "rows": rows }),
        )
        .await;
        assert_error(status, &body, "validation_failed", &format!("rows={rows}"));
    }

    let (status, body) = create_pty(&rig, &workspace, json!({ "workspace_id": workspace })).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "omitted dimensions use host defaults: {body}"
    );
    let session_id = body["session_id"].as_str().expect("session id").to_owned();
    assert!(
        wait_pty_status(&rig, &workspace, &session_id, "running").await,
        "a newly spawned shell must be running"
    );

    let auth = format!("auth.{TOKEN}");
    let path = format!("/ws/pty/{session_id}");
    let (mut ws, _) = ws_try(
        rig.handle.addr(),
        &path,
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await
    .expect("pty upgrade");
    let _ = ws.next().await;

    ws.send(WsMessage::Text(
        json!({ "type": "resize", "cols": 120, "rows": 40 })
            .to_string()
            .into(),
    ))
    .await
    .expect("valid resize");
    let mut errors = 0;
    // The live PTY forwards binary output frames interleaved with control errors, so drain
    // non-error frames until the expected typed errors arrive instead of counting raw reads.
    for bad in [
        json!({ "type": "resize", "cols": 0, "rows": 24 }),
        json!({ "type": "unknown_future_frame" }),
    ] {
        ws.send(WsMessage::Text(bad.to_string().into()))
            .await
            .expect("control frame");
        ws.send(WsMessage::Text("{malformed".to_owned().into()))
            .await
            .expect("malformed frame");
        let mut pair_errors = 0;
        while pair_errors < 2 {
            let frame = timeout(Duration::from_secs(2), ws.next())
                .await
                .expect("PTY frame arrives within 2s while collecting typed errors")
                .expect("frame")
                .expect("frame result");
            if let WsMessage::Text(text) = frame
                && let Ok(value) = serde_json::from_str::<Value>(&text)
                && value["type"] == json!("error")
            {
                assert_eq!(value["code"], json!("validation_failed"), "{value}");
                pair_errors += 1;
                errors += 1;
            }
        }
    }
    assert_eq!(errors, 4, "each invalid frame must produce a typed error");
    assert!(
        wait_pty_status(&rig, &workspace, &session_id, "running").await,
        "control errors must not close a running session"
    );
    assert_eq!(delete_pty(&rig, &session_id).await, StatusCode::OK);
    assert_eq!(
        delete_pty(&rig, &session_id).await,
        StatusCode::NOT_FOUND,
        "an evicted session must be absent"
    );

    let (status, body) = create_pty(&rig, &workspace, json!({ "workspace_id": workspace })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let short_id = body["session_id"]
        .as_str()
        .expect("short session id")
        .to_owned();
    let (mut writer, _) = ws_try(
        rig.handle.addr(),
        &format!("/ws/pty/{short_id}"),
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await
    .expect("short session upgrade");
    let _ = writer.next().await;
    writer
        .send(WsMessage::Binary(
            b"printf replay-marker; exit 7\n".to_vec().into(),
        ))
        .await
        .expect("write exit command");
    let (output, code, closed) = read_pty_until_exit(&mut writer, Duration::from_secs(10)).await;
    assert_eq!(code, Some(7), "exit frame must carry the child exit code");
    assert!(closed, "normal exit must close the socket");
    assert!(
        String::from_utf8_lossy(&output).contains("replay-marker"),
        "live output must be delivered before exit"
    );
    assert!(
        wait_pty_status(&rig, &workspace, &short_id, "exited").await,
        "the session must transition to exited"
    );

    let (mut replay, _) = ws_try(
        rig.handle.addr(),
        &format!("/ws/pty/{short_id}"),
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await
    .expect("late replay upgrade");
    let (replayed, replay_code, replay_close) =
        read_pty_until_exit(&mut replay, Duration::from_secs(10)).await;
    assert!(
        String::from_utf8_lossy(&replayed).contains("replay-marker"),
        "the exited session must replay its binary backlog"
    );
    assert_eq!(replay_code, Some(7));
    assert!(replay_close, "replay ends with a normal 1000 close");

    let denied = ws_try(
        rig.handle.addr(),
        &format!("/ws/pty/{short_id}"),
        FOREIGN_ORIGIN,
        &[V1],
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(
        denied.err(),
        Some(WsStatus::FORBIDDEN),
        "a cross-origin cookie upgrade must be forbidden"
    );
    for (label, protocols, cookie, query) in [
        ("query credential", vec![V1], None, Some("token=leak")),
        ("missing credential", vec![V1], None, None),
        ("invalid credential", vec![V1, "auth.deadbeef"], None, None),
    ] {
        let attempt = ws_try(
            rig.handle.addr(),
            &format!("/ws/pty/{short_id}"),
            &format!("http://{}", rig.handle.addr()),
            &protocols,
            cookie,
            query,
        )
        .await;
        assert_eq!(
            attempt.err(),
            Some(WsStatus::UNAUTHORIZED),
            "{label} must be unauthorized"
        );
    }
    let missing = ws_try(
        rig.handle.addr(),
        "/ws/pty/unknown-session",
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await;
    assert_eq!(
        missing.err(),
        Some(WsStatus::NOT_FOUND),
        "an unknown session must 404 before upgrade"
    );
    assert_eq!(delete_pty(&rig, &short_id).await, StatusCode::OK);
    rig.handle.shutdown().await;
}

// AC-010: only running sessions consume the quota; an exited replay buffer frees its slot and can
// still be deleted explicitly.
#[cfg(unix)]
#[tokio::test]
async fn pty_quota_counts_running_sessions_only() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let workspace = rig.main_workspace_id.clone();
    let mut sessions = Vec::new();
    for _ in 0..MAX_PTY_SESSIONS {
        let (status, body) =
            create_pty(&rig, &workspace, json!({ "workspace_id": workspace })).await;
        assert_eq!(status, StatusCode::OK, "running session spawn: {body}");
        sessions.push(body["session_id"].as_str().expect("session id").to_owned());
    }
    let (status, body) = create_pty(&rig, &workspace, json!({ "workspace_id": workspace })).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(body["code"], json!("quota_exceeded"));

    let auth = format!("auth.{TOKEN}");
    let (mut ws, _) = ws_try(
        rig.handle.addr(),
        &format!("/ws/pty/{}", sessions[0]),
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await
    .expect("pty upgrade");
    let _ = ws.next().await;
    ws.send(WsMessage::Binary(b"exit 0\n".to_vec().into()))
        .await
        .expect("send exit");
    let (_, code, _) = read_pty_until_exit(&mut ws, Duration::from_secs(10)).await;
    assert_eq!(code, Some(0));
    assert!(
        wait_pty_status(&rig, &workspace, &sessions[0], "exited").await,
        "the first session must be exited"
    );

    let (status, body) = create_pty(&rig, &workspace, json!({ "workspace_id": workspace })).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an exited replay buffer must not hold a quota slot: {body}"
    );
    let replacement = body["session_id"]
        .as_str()
        .expect("replacement id")
        .to_owned();
    assert!(wait_pty_status(&rig, &workspace, &replacement, "running").await);

    assert_eq!(delete_pty(&rig, &sessions[0]).await, StatusCode::OK);
    assert_eq!(
        delete_pty(&rig, &sessions[0]).await,
        StatusCode::NOT_FOUND,
        "a purged replay buffer must no longer be addressable"
    );
    rig.handle.shutdown().await;
}

// AC-011: a flooding PTY with a stalled reader must not delay /ws/rpc approvals or cancellations,
// while binary frames stay inside the 64 KiB coalescing bound.
#[cfg(unix)]
#[tokio::test]
async fn pty_flood_does_not_block_rpc_control_channel() {
    let script = MockTurnScript {
        events: vec![NormalizedAgentEvent::ApprovalRequested {
            request_id: "flood-approval".to_owned(),
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest {
                tool_name: Some("Bash".to_owned()),
                command: Some("echo flood".to_owned()),
                payload: json!({}),
            },
        }],
        await_approval: true,
        ..Default::default()
    };
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), script).await;
    let mut rpc = rpc_connect(&rig).await;
    let submitted = rpc
        .call(
            1,
            "message_submit",
            json!({
                "thread_id": rig.main_thread_id,
                "message": { "text": "start approval", "attachments": [] },
                "dispatch_mode": "start_immediately",
                "delivery_intent": "auto",
                "provider": null,
                "model": null,
                "reasoning_effort": null,
            }),
        )
        .await;
    assert_eq!(submitted["status"], json!("accepted"));
    assert!(
        wait_for(
            || async {
                !rig.storage
                    .list_pending_approvals(&rig.main_thread_id)
                    .await
                    .unwrap_or_default()
                    .is_empty()
            },
            Duration::from_secs(5),
        )
        .await,
        "an approval must become pending"
    );
    let approval_id = rig
        .storage
        .list_pending_approvals(&rig.main_thread_id)
        .await
        .expect("pending approvals")[0]
        .approval_id
        .clone();
    let turn_id = rig
        .storage
        .list_turns(&rig.main_thread_id)
        .await
        .expect("turns")[0]
        .turn_id
        .clone();

    let (status, body) = create_pty(
        &rig,
        &rig.main_workspace_id,
        json!({ "workspace_id": rig.main_workspace_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let session_id = body["session_id"].as_str().expect("session id").to_owned();
    let auth = format!("auth.{TOKEN}");
    let (mut flooded, _) = ws_try(
        rig.handle.addr(),
        &format!("/ws/pty/{session_id}"),
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await
    .expect("pty upgrade");
    let _ = flooded.next().await;
    flooded
        .send(WsMessage::Binary(
            b"i=0; while [ $i -lt 20000 ]; do printf '0123456789abcdef0123456789abcdef0123456789abcdef'; i=$((i+1)); done\n"
                .to_vec()
                .into(),
        ))
        .await
        .expect("start flood");

    let decision = serde_json::to_value(ApprovalDecision {
        outcome: ApprovalOutcome::Approved,
        modified_input: None,
        answer: None,
        answers: None,
        answers_grouped: None,
    })
    .expect("decision");
    let start = Instant::now();
    let approval_reply = rpc
        .call_frame(
            2,
            "approval_respond",
            json!({
                "thread_id": rig.main_thread_id,
                "approval_id": approval_id,
                "decision": decision,
            }),
        )
        .await;
    let cancel_reply = rpc
        .call_frame(
            3,
            "turn_cancel",
            json!({
                "thread_id": rig.main_thread_id,
                "turn_id": turn_id,
                "hold_queue": false,
            }),
        )
        .await;
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "RPC replies must not wait for a stalled PTY consumer: {elapsed:?}"
    );
    assert!(approval_reply.get("id").is_some() && cancel_reply.get("id").is_some());
    assert!(approval_reply.get("error").is_none(), "{approval_reply}");
    assert!(cancel_reply.get("error").is_none(), "{cancel_reply}");

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut frames = 0;
    let mut largest = 0;
    let mut total = 0;
    while Instant::now() < deadline {
        match timeout(Duration::from_millis(100), flooded.next()).await {
            Ok(Some(Ok(WsMessage::Binary(chunk)))) => {
                frames += 1;
                largest = largest.max(chunk.len());
                total += chunk.len();
            }
            Ok(Some(Ok(WsMessage::Close(_)))) | Ok(Some(Err(_))) | Ok(None) => break,
            _ => {}
        }
    }
    assert!(frames > 0, "the flooded PTY must produce binary frames");
    assert!(
        largest <= 64 * 1024,
        "a coalesced frame may not exceed 64 KiB"
    );
    assert!(total < 8 * MIB, "backlog must stay bounded: {total} bytes");
    rig.handle.shutdown().await;
}

// AC-013: upload limits, SHA-256 dedup, XSS headers, thread ownership, non-upload body cap and the
// cleaned-workspace read/write split are all enforced on the public HTTP surface.
#[tokio::test]
async fn attachments_limits_dedup_headers_ownership_and_cleaned_guard() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let thread_a = rig.main_thread_id.clone();
    let (thread_b, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "attachment-other",
        None,
    )
    .await;

    let png = png_bytes(3 * MIB);
    let (status, uploaded) =
        upload(&rig, &thread_a, "image.png", "image/png", png.clone(), 0).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "3 MiB PNG upload must succeed: {uploaded}"
    );
    let sha = uploaded["sha256"].as_str().expect("sha256").to_owned();
    assert_eq!(sha.len(), 64, "blob address must be a SHA-256 digest");
    assert_eq!(uploaded["size_bytes"], json!(3 * MIB));
    let attachment_id = uploaded["attachment_id"]
        .as_str()
        .expect("attachment id")
        .to_owned();

    let (status, duplicate) = upload(&rig, &thread_a, "copy.png", "image/png", png, 0).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        duplicate["sha256"],
        json!(sha),
        "identical bytes must share one content-addressed blob"
    );

    let (status, body) = upload(&rig, &thread_a, "empty.png", "image/png", Vec::new(), 0).await;
    assert_error(status, &body, "validation_failed", "zero-byte upload");

    for (label, size, preamble) in [
        ("limit + 1", MAX_ATTACHMENT + 1, 0),
        ("18 MiB", 18 * MIB, 0),
        ("malformed preamble", 4 * MIB, MAX_ATTACHMENT + MIB + 2),
    ] {
        let (status, body) = upload(
            &rig,
            &thread_a,
            "large.png",
            "image/png",
            vec![0u8; size],
            preamble,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::PAYLOAD_TOO_LARGE,
            "{label}: {status} {body}"
        );
        assert_eq!(body["code"], json!("payload_too_large"), "{label}: {body}");
    }

    let (status, _, listing) = response_json(
        http(
            &rig.state,
            bearer(
                req("GET", &format!("/api/threads/{thread_a}/attachments")),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listing["attachments"].as_array().map(Vec::len),
        Some(2),
        "metadata must be reloadable across requests"
    );

    let (status, html) = upload(
        &rig,
        &thread_a,
        "page.html",
        "text/html",
        b"<script>alert(1)</script>".to_vec(),
        0,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{html}");
    let html_id = html["attachment_id"].as_str().expect("html attachment id");
    let download = http(
        &rig.state,
        bearer(req("GET", &format!("/api/attachments/{html_id}")), TOKEN),
    )
    .await;
    assert_eq!(download.status(), StatusCode::OK);
    assert_eq!(
        download
            .headers()
            .get("x-content-type-options")
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    assert!(
        download
            .headers()
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("attachment")),
        "active content must be offered as a download"
    );
    assert_eq!(
        to_bytes(download.into_body(), usize::MAX)
            .await
            .expect("download body")
            .to_vec(),
        b"<script>alert(1)</script>".to_vec()
    );

    let mut rpc = rpc_connect(&rig).await;
    let foreign = rpc
        .call_frame(
            1,
            "message_submit",
            json!({
                "thread_id": thread_b,
                "message": { "text": "steal", "attachments": [attachment_id] },
                "dispatch_mode": "start_immediately",
                "delivery_intent": "auto",
                "provider": null,
                "model": null,
                "reasoning_effort": null,
            }),
        )
        .await;
    assert!(
        foreign.get("error").is_some() || foreign["result"]["status"] == json!("rejected"),
        "a foreign thread must not reference another thread's attachment: {foreign}"
    );

    let oversized_request = Request::builder()
        .method("POST")
        .uri("/api/projects")
        .header("content-type", "application/json")
        .body(Body::from(vec![b'x'; 17 * MIB]))
        .expect("oversized non-upload request");
    assert_eq!(
        http(&rig.state, bearer(oversized_request, TOKEN))
            .await
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE,
        "non-upload endpoints keep the global 16 MiB cap"
    );

    let repo = GitRepo::init("attachment-clean");
    repo.write("README", "base\n");
    repo.commit("base");
    let git_rig = new_rig(&repo.root, MockTurnScript::default()).await;
    patch_auto_worktree(&git_rig, true).await;
    let (cleaned_thread, cleaned_workspace) = create_thread(
        &git_rig.storage,
        &git_rig.runtime,
        &git_rig.project_id,
        "cleaned-attachment",
        Some(WorkspaceMode::Worktree),
    )
    .await;
    let (status, historical) = upload(
        &git_rig,
        &cleaned_thread,
        "history.png",
        "image/png",
        png_bytes(1024),
        0,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{historical}");
    let historical_id = historical["attachment_id"].as_str().expect("id").to_owned();

    let mut git_rpc = rpc_connect(&git_rig).await;
    let clean = git_rpc
        .call(
            2,
            "workspace_clean",
            json!({
                "project_id": git_rig.project_id,
                "workspace_id": cleaned_workspace,
                "force": true,
            }),
        )
        .await;
    assert!(
        clean["status"] == json!("accepted") || clean["workspace"]["status"] == json!("cleaned"),
        "clean must succeed: {clean}"
    );
    let (status, body) = upload(
        &git_rig,
        &cleaned_thread,
        "blocked.png",
        "image/png",
        png_bytes(2048),
        0,
    )
    .await;
    assert_error(
        status,
        &body,
        "invalid_state",
        "upload on cleaned workspace",
    );
    let historical_download = http(
        &git_rig.state,
        bearer(
            req("GET", &format!("/api/attachments/{historical_id}")),
            TOKEN,
        ),
    )
    .await;
    assert_eq!(
        historical_download.status(),
        StatusCode::OK,
        "historical attachments remain downloadable after cleanup"
    );
    assert_eq!(
        historical_download
            .headers()
            .get("x-content-type-options")
            .and_then(|value| value.to_str().ok()),
        Some("nosniff")
    );
    rig.handle.shutdown().await;
    git_rig.handle.shutdown().await;
}

// AC-009/AC-002: Quick Actions are workspace-scoped, cleaned workspaces reject them, cancelled
// approvals cannot be revived, and an over-quota trusted run has no side-effect broadcast.
#[cfg(unix)]
#[tokio::test]
async fn quick_actions_http_and_approval_lifecycle() {
    let repo = GitRepo::init("quick-actions");
    repo.write(
        ".braid/config.toml",
        r#"
[[quick_actions]]
action_id = "echo"
command = "echo"
args = ["hello"]
cwd = "."
"#,
    );
    repo.commit("declare quick actions");
    let rig = new_rig(&repo.root, MockTurnScript::default()).await;
    patch_auto_worktree(&rig, true).await;
    let (thread_id, workspace_id) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "quick-actions-thread",
        Some(WorkspaceMode::Worktree),
    )
    .await;

    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!(
                        "/api/projects/{}/quick-actions?workspace_id={workspace_id}",
                        rig.project_id
                    ),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["workspace_id"], json!(workspace_id));
    assert!(
        body["actions"].as_array().is_some_and(|actions| actions
            .iter()
            .any(|action| action["action_id"] == json!("echo"))),
        "the declared action must be advertised: {body}"
    );
    assert!(body["warnings"].is_array() && body["pending_approvals"].is_array());

    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!(
                        "/api/projects/{}/quick-actions?workspace_id=missing",
                        rig.project_id
                    ),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a missing workspace id is NotFound: {body}"
    );
    assert_error(status, &body, "not_found", "missing workspace");

    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!("/api/projects/{}/quick-actions", rig.project_id),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["workspace_id"],
        json!(rig.main_workspace_id),
        "omitting workspace_id must default to main"
    );

    let mut rpc = rpc_connect(&rig).await;
    let first_run = rpc
        .call_frame(
            1,
            "quick_action_run",
            json!({
                "project_id": rig.project_id,
                "workspace_id": workspace_id,
                "thread_id": thread_id,
                "action_id": "echo",
            }),
        )
        .await;
    assert!(
        first_run.to_string().contains("approval_required"),
        "an untrusted action needs approval: {first_run}"
    );
    let approval_id = first_run["result"]["approval"]["approval_id"]
        .as_str()
        .or_else(|| first_run["result"]["approval_id"].as_str())
        .expect("approval id")
        .to_owned();

    let cleaned = rpc
        .call(
            2,
            "workspace_clean",
            json!({
                "project_id": rig.project_id,
                "workspace_id": workspace_id,
                "force": true,
            }),
        )
        .await;
    assert!(
        cleaned["status"] == json!("accepted")
            || cleaned["workspace"]["status"] == json!("cleaned"),
        "clean must succeed: {cleaned}"
    );
    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!(
                        "/api/projects/{}/quick-actions?workspace_id={workspace_id}",
                        rig.project_id
                    ),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_error(
        status,
        &body,
        "invalid_state",
        "quick actions on cleaned workspace",
    );
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/workspaces/{workspace_id}/pty"))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "workspace_id": workspace_id }).to_string(),
        ))
        .expect("pty on cleaned workspace");
    let (status, _, body) = response_json(http(&rig.state, bearer(request, TOKEN)).await).await;
    assert_error(status, &body, "invalid_state", "PTY on cleaned workspace");

    let revived = rpc
        .call_frame(
            3,
            "action_approval_respond",
            json!({
                "approval_id": approval_id,
                "outcome": "allow_once",
                "command_id": "late-approval-respond",
            }),
        )
        .await;
    assert!(
        revived.to_string().contains("approval_already_resolved"),
        "a clean-cancelled approval must stay resolved: {revived}"
    );

    let (quota_thread, quota_workspace) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "quota-actions",
        Some(WorkspaceMode::Worktree),
    )
    .await;
    let pending = rpc
        .call_frame(
            4,
            "quick_action_run",
            json!({
                "project_id": rig.project_id,
                "workspace_id": quota_workspace,
                "thread_id": quota_thread,
                "action_id": "echo",
            }),
        )
        .await;
    assert!(
        pending.to_string().contains("approval_required"),
        "{pending}"
    );
    let pending_id = pending["result"]["approval"]["approval_id"]
        .as_str()
        .or_else(|| pending["result"]["approval_id"].as_str())
        .expect("approval id")
        .to_owned();
    let trusted = rpc
        .call_frame(
            5,
            "action_approval_respond",
            json!({ "approval_id": pending_id, "outcome": "trust_always" }),
        )
        .await;
    assert!(
        trusted.get("error").is_none(),
        "trust_always must spawn a PTY: {trusted}"
    );

    // Worktree-scoped listing must reflect trust recorded under the canonical project root.
    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!(
                        "/api/projects/{}/quick-actions?workspace_id={quota_workspace}",
                        rig.project_id
                    ),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "worktree listing must stay readable: {body}"
    );
    assert_eq!(body["workspace_id"], json!(quota_workspace));
    let echo = body["actions"]
        .as_array()
        .and_then(|actions| {
            actions
                .iter()
                .find(|action| action["action_id"] == json!("echo"))
        })
        .expect("the declared echo action");
    assert_eq!(
        echo["trust"],
        json!("trusted"),
        "a worktree action trusted at the canonical project root must not show stale untrusted: {body}"
    );

    let (status, sessions) = pty_sessions(&rig, &quota_workspace).await;
    assert_eq!(status, StatusCode::OK, "{sessions}");
    // Fill the running quota through the public endpoint. The workspace listing also retains
    // Quick Action replays, so probe the endpoint instead of counting the listing.
    let mut created = 0;
    loop {
        let (status, body) = create_pty(
            &rig,
            &quota_workspace,
            json!({ "workspace_id": quota_workspace }),
        )
        .await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
        assert_eq!(status, StatusCode::OK, "fill quota {created}: {body}");
        created += 1;
        assert!(created <= MAX_PTY_SESSIONS, "quota must be enforced");
    }
    let over_quota = rpc
        .call_frame(
            20,
            "quick_action_run",
            json!({
                "project_id": rig.project_id,
                "workspace_id": quota_workspace,
                "thread_id": quota_thread,
                "action_id": "echo",
            }),
        )
        .await;
    assert!(
        over_quota.to_string().contains("quota_exceeded"),
        "a trusted run at PTY quota must fail: {over_quota}"
    );
    assert!(
        !rpc.wait_event(Duration::from_millis(800), |frame| frame
            .to_string()
            .contains("quick_actions_updated"))
            .await,
        "a failed run must not broadcast QuickActionsUpdated"
    );
    rig.handle.shutdown().await;
}

// AC-001: every retained terminal bound to a workspace is listed, including Quick Action
// sessions, while another workspace's terminal and an explicitly closed session stay hidden.
#[cfg(unix)]
#[tokio::test]
async fn workspace_pty_listing_includes_quick_actions_and_excludes_foreign_and_closed() {
    let repo = GitRepo::init("pty-listing");
    repo.write(
        ".braid/config.toml",
        r#"
[[quick_actions]]
action_id = "lingerer"
command = "sleep"
args = ["30"]
cwd = "."
"#,
    );
    repo.commit("declare quick action");
    let rig = new_rig(&repo.root, MockTurnScript::default()).await;
    patch_auto_worktree(&rig, true).await;
    let (thread_id, workspace_id) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "listing-owner",
        Some(WorkspaceMode::Worktree),
    )
    .await;
    let (_, foreign_workspace) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "listing-foreign",
        Some(WorkspaceMode::Worktree),
    )
    .await;

    let mut rpc = rpc_connect(&rig).await;
    let pending = rpc
        .call_frame(
            1,
            "quick_action_run",
            json!({
                "project_id": rig.project_id,
                "workspace_id": workspace_id,
                "thread_id": thread_id,
                "action_id": "lingerer",
            }),
        )
        .await;
    assert!(
        pending.to_string().contains("approval_required"),
        "an untrusted action needs approval: {pending}"
    );
    let approval_id = pending["result"]["approval"]["approval_id"]
        .as_str()
        .or_else(|| pending["result"]["approval_id"].as_str())
        .expect("approval id")
        .to_owned();
    let approved = rpc
        .call_frame(
            2,
            "action_approval_respond",
            json!({ "approval_id": approval_id, "outcome": "allow_once" }),
        )
        .await;
    assert!(approved.get("error").is_none(), "{approved}");
    let quick_action_id = approved["result"]["pty_session_id"]
        .as_str()
        .expect("quick action pty session id")
        .to_owned();

    let (status, body) =
        create_pty(&rig, &workspace_id, json!({ "workspace_id": workspace_id })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let interactive_id = body["session_id"].as_str().expect("session id").to_owned();
    let (status, foreign) = create_pty(
        &rig,
        &foreign_workspace,
        json!({ "workspace_id": foreign_workspace }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{foreign}");
    let foreign_id = foreign["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();

    let (status, listing) = pty_sessions(&rig, &workspace_id).await;
    assert_eq!(status, StatusCode::OK, "{listing}");
    let ids: Vec<&str> = listing["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .filter_map(|session| session["session_id"].as_str())
        .collect();
    assert!(
        ids.contains(&quick_action_id.as_str()),
        "a Quick Action terminal must appear in the workspace PTY listing: {listing}"
    );
    assert!(
        ids.contains(&interactive_id.as_str()),
        "the interactive terminal must appear too: {listing}"
    );
    assert!(
        !ids.contains(&foreign_id.as_str()),
        "another workspace's terminal must not leak into the listing: {listing}"
    );

    assert_eq!(delete_pty(&rig, &quick_action_id).await, StatusCode::OK);
    let (_, after_close) = pty_sessions(&rig, &workspace_id).await;
    let remaining: Vec<&str> = after_close["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .filter_map(|session| session["session_id"].as_str())
        .collect();
    assert!(
        !remaining.contains(&quick_action_id.as_str()),
        "a closed Quick Action session must leave the listing: {after_close}"
    );
    rig.handle.shutdown().await;
}

// AC-005: a missing workspace directory is refused with invalid_state and stays absent, while an
// existing workspace directory still opens a running PTY.
#[cfg(unix)]
#[tokio::test]
async fn pty_creation_refuses_missing_workspace_directory_without_creating_it() {
    let parent = TempDir::new().expect("pty parent");
    let root = parent.path().join("root");
    std::fs::create_dir_all(&root).expect("create project root");
    let root = std::fs::canonicalize(&root).expect("canonical root");
    let rig = new_rig(&root, MockTurnScript::default()).await;

    // Positive side of the contract: an existing directory opens a running session.
    let (status, body) = create_pty(
        &rig,
        &rig.main_workspace_id,
        json!({ "workspace_id": rig.main_workspace_id }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an existing workspace directory must open a PTY: {body}"
    );
    let session_id = body["session_id"].as_str().expect("session id").to_owned();
    assert!(
        wait_pty_status(&rig, &rig.main_workspace_id, &session_id, "running").await,
        "the PTY on an existing directory must be running"
    );

    // A workspace whose directory has been deleted is refused and the directory stays absent.
    let deleted = root.join("deleted-workspace");
    std::fs::create_dir_all(&deleted).expect("create workspace directory");
    let project = rig
        .storage
        .create_project("Deleted", deleted.to_str().expect("utf8"), "main")
        .await
        .expect("create project");
    let workspace_id = rig
        .storage
        .list_workspaces(&project.project_id)
        .await
        .expect("list workspaces")[0]
        .workspace_id
        .clone();
    std::fs::remove_dir_all(&deleted).expect("delete workspace directory");
    assert!(!deleted.exists(), "the fixture directory must start absent");

    let (status, body) =
        create_pty(&rig, &workspace_id, json!({ "workspace_id": workspace_id })).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a missing workspace directory must conflict: {body}"
    );
    assert_eq!(body["code"], json!("invalid_state"), "{body}");
    assert!(
        !deleted.exists(),
        "a refused PTY must not recreate the deleted workspace directory"
    );
    rig.handle.shutdown().await;
}

fn assert_download_headers(
    response: &axum::response::Response<Body>,
    expected_content_type: &str,
    expected_disposition: &str,
    label: &str,
) {
    let headers = response.headers();
    assert_eq!(
        headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some(expected_content_type),
        "{label}: unexpected content type"
    );
    assert_eq!(
        headers
            .get("x-content-type-options")
            .and_then(|value| value.to_str().ok()),
        Some("nosniff"),
        "{label}: nosniff must be present"
    );
    assert_eq!(
        headers
            .get("content-security-policy")
            .and_then(|value| value.to_str().ok()),
        Some("sandbox"),
        "{label}: sandbox CSP must be present"
    );
    assert_eq!(
        headers
            .get("content-disposition")
            .and_then(|value| value.to_str().ok()),
        Some(expected_disposition),
        "{label}: exact Content-Disposition must be present"
    );
}

async fn download_attachment(rig: &Rig, attachment_id: &str) -> axum::response::Response<Body> {
    http(
        &rig.state,
        bearer(
            req("GET", &format!("/api/attachments/{attachment_id}")),
            TOKEN,
        ),
    )
    .await
}

// AC-018: every download is a fixed download response, including non-ASCII names and active
// content types; the ASCII fallback and RFC 5987 encoded filename must both be on the wire.
#[tokio::test]
async fn attachment_downloads_force_download_headers_and_downgrade_active_mime() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let cases = [
        (
            "测试.html",
            "text/html",
            b"<script>alert(1)</script>".to_vec(),
            "application/octet-stream",
            "attachment; filename=\"__.html\"; filename*=UTF-8''%E6%B5%8B%E8%AF%95.html",
        ),
        (
            "图.svg",
            "image/svg+xml",
            b"<svg onload=alert(1)>".to_vec(),
            "application/octet-stream",
            "attachment; filename=\"_.svg\"; filename*=UTF-8''%E5%9B%BE.svg",
        ),
        (
            "图.svg",
            "image/svg+xml; charset=utf-8",
            b"<svg onload=alert(2)>".to_vec(),
            "application/octet-stream",
            "attachment; filename=\"_.svg\"; filename*=UTF-8''%E5%9B%BE.svg",
        ),
        (
            "shot.png",
            "image/png",
            png_bytes(64),
            "image/png",
            "attachment; filename=\"shot.png\"; filename*=UTF-8''shot.png",
        ),
        (
            "doc.xhtml",
            "application/xhtml+xml",
            b"<x xmlns='http://www.w3.org/1999/xhtml'>".to_vec(),
            "application/octet-stream",
            "attachment; filename=\"doc.xhtml\"; filename*=UTF-8''doc.xhtml",
        ),
    ];

    for (name, mime, bytes, expected_type, expected_disposition) in cases {
        let (status, uploaded) =
            upload(&rig, &rig.main_thread_id, name, mime, bytes.clone(), 0).await;
        assert_eq!(status, StatusCode::OK, "upload {name} ({mime}): {uploaded}");
        let id = uploaded["attachment_id"]
            .as_str()
            .expect("attachment id")
            .to_owned();
        let response = download_attachment(&rig, &id).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "download {name} ({mime}) must succeed"
        );
        assert_download_headers(&response, expected_type, expected_disposition, name);
        assert_eq!(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("download body")
                .to_vec(),
            bytes,
            "{name}: the original bytes must survive the hardening headers"
        );
    }
    rig.handle.shutdown().await;
}

// AC-018: blob downloads never infer content type from stored bytes and always carry the same
// download, nosniff and sandbox headers.
#[tokio::test]
async fn blob_download_always_sends_binary_download_headers() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let bytes = b"<script>alert(1)</script>".to_vec();
    let digest = rig.state.blobs.put(&bytes).await.expect("store blob");
    let response = http(
        &rig.state,
        bearer(req("GET", &format!("/api/blobs/{digest}")), TOKEN),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "stored blob must be served"
    );
    assert_download_headers(
        &response,
        "application/octet-stream",
        "attachment",
        "blob download",
    );
    assert_eq!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("blob body")
            .to_vec(),
        bytes,
        "the blob body must be unchanged"
    );
    rig.handle.shutdown().await;
}

// WP-5: large attachment and blob downloads stream in bounded chunks with the exact stored bytes.
#[tokio::test]
async fn large_attachment_and_blob_downloads_stream_with_correct_bytes() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let bytes: Vec<u8> = (0..3 * MIB).map(|index| (index % 251) as u8).collect();

    let (status, uploaded) = upload(
        &rig,
        &rig.main_thread_id,
        "large.bin",
        "application/octet-stream",
        bytes.clone(),
        0,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{uploaded}");
    let id = uploaded["attachment_id"]
        .as_str()
        .expect("attachment id")
        .to_owned();
    let response = download_attachment(&rig, &id).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let first = stream.next().await.expect("first chunk").expect("chunk");
    assert!(
        !first.is_empty() && first.len() <= 64 * 1024,
        "attachment chunks must be bounded: {}",
        first.len()
    );
    let mut received = first.to_vec();
    while let Some(chunk) = stream.next().await {
        received.extend_from_slice(&chunk.expect("chunk"));
    }
    assert_eq!(received, bytes, "streamed attachment bytes must match");

    let digest = rig.state.blobs.put(&bytes).await.expect("store blob");
    let response = http(
        &rig.state,
        bearer(req("GET", &format!("/api/blobs/{digest}")), TOKEN),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let first = stream
        .next()
        .await
        .expect("first blob chunk")
        .expect("chunk");
    assert!(
        !first.is_empty() && first.len() <= 64 * 1024,
        "blob chunks must be bounded: {}",
        first.len()
    );
    let mut received = first.to_vec();
    while let Some(chunk) = stream.next().await {
        received.extend_from_slice(&chunk.expect("chunk"));
    }
    assert_eq!(received, bytes, "streamed blob bytes must match");
    rig.handle.shutdown().await;
}

// WP-7: PTY identifiers are opaque 128-bit hex values, cross-workspace delete is refused, and a
// session whose owning workspace is no longer known can be neither attached nor deleted.
#[cfg(unix)]
#[tokio::test]
async fn pty_ownership_refuses_foreign_workspace_and_unknown_owner() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let main_workspace = rig.main_workspace_id.clone();

    let (status, body) = create_pty(
        &rig,
        &main_workspace,
        json!({ "workspace_id": main_workspace }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let session_id = body["session_id"].as_str().expect("session id").to_owned();
    assert_eq!(session_id.len(), 32, "session id must be 128-bit hex");
    assert!(
        session_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "session id must be lowercase hex: {session_id}"
    );
    assert!(
        wait_pty_status(&rig, &main_workspace, &session_id, "running").await,
        "session must be running"
    );

    let foreign_root = root.path().join("foreign-project");
    std::fs::create_dir_all(&foreign_root).expect("foreign root");
    let foreign_project = rig
        .storage
        .create_project("Foreign", foreign_root.to_str().expect("utf8"), "main")
        .await
        .expect("foreign project");
    let foreign_workspace = rig
        .storage
        .list_workspaces(&foreign_project.project_id)
        .await
        .expect("list foreign workspaces")[0]
        .workspace_id
        .clone();

    let mismatched = http(
        &rig.state,
        bearer(
            req(
                "DELETE",
                &format!("/api/pty/{session_id}?workspace_id={foreign_workspace}"),
            ),
            TOKEN,
        ),
    )
    .await
    .status();
    assert_eq!(
        mismatched,
        StatusCode::NOT_FOUND,
        "a delete scoped to a foreign workspace must be refused"
    );
    assert!(
        wait_pty_status(&rig, &main_workspace, &session_id, "running").await,
        "a refused foreign delete must leave the session running"
    );
    let matched = http(
        &rig.state,
        bearer(
            req(
                "DELETE",
                &format!("/api/pty/{session_id}?workspace_id={main_workspace}"),
            ),
            TOKEN,
        ),
    )
    .await
    .status();
    assert_eq!(
        matched,
        StatusCode::OK,
        "the owning workspace may delete its session"
    );

    let (status, body) = create_pty(
        &rig,
        &foreign_workspace,
        json!({ "workspace_id": foreign_workspace }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let foreign_session = body["session_id"].as_str().expect("session id").to_owned();
    assert!(wait_pty_status(&rig, &foreign_workspace, &foreign_session, "running").await);
    rig.storage
        .delete_project(&foreign_project.project_id)
        .await
        .expect("remove foreign project");

    let auth = format!("auth.{TOKEN}");
    let attempt = ws_try(
        rig.handle.addr(),
        &format!("/ws/pty/{foreign_session}"),
        &rig.origin,
        &[V1, auth.as_str()],
        None,
        None,
    )
    .await;
    assert_eq!(
        attempt.err(),
        Some(WsStatus::NOT_FOUND),
        "an attach whose owning workspace is unknown must be refused"
    );
    let ownerless_delete = http(
        &rig.state,
        bearer(req("DELETE", &format!("/api/pty/{foreign_session}")), TOKEN),
    )
    .await
    .status();
    assert_eq!(
        ownerless_delete,
        StatusCode::NOT_FOUND,
        "a delete whose owning workspace is unknown must be refused"
    );
    rig.state
        .pty
        .close_session(&foreign_session)
        .await
        .expect("clean up foreign session");
    rig.handle.shutdown().await;
}

// WP-7: repeated failed attaches and deletes from one source are throttled before identifiers can
// be probed.
#[cfg(unix)]
#[tokio::test]
async fn pty_attach_failures_are_throttled() {
    let root = TempDir::new().expect("temp root");
    let rig = new_rig(root.path(), MockTurnScript::default()).await;
    let auth = format!("auth.{TOKEN}");
    let unknown = "0".repeat(32);

    for attempt in 0..9 {
        let result = ws_try(
            rig.handle.addr(),
            &format!("/ws/pty/{unknown}"),
            &rig.origin,
            &[V1, auth.as_str()],
            None,
            None,
        )
        .await;
        let expected = if attempt < 8 {
            WsStatus::NOT_FOUND
        } else {
            WsStatus::TOO_MANY_REQUESTS
        };
        assert_eq!(result.err(), Some(expected), "attempt {attempt}");
    }
    let throttled_delete = http(
        &rig.state,
        bearer(req("DELETE", &format!("/api/pty/{unknown}")), TOKEN),
    )
    .await
    .status();
    assert_eq!(
        throttled_delete,
        StatusCode::TOO_MANY_REQUESTS,
        "the same source must be throttled for delete probes too"
    );
    rig.handle.shutdown().await;
}

/// Oneshot HTTP against one already-built router so per-router rate-limit buckets accumulate.
async fn router_http(
    router: &axum::Router,
    request: Request<Body>,
) -> axum::response::Response<Body> {
    let mut request = request;
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds")
}

// WP-7: an omitted diff limit is capped to the maximum page size and reports continuation.
#[tokio::test]
async fn diff_without_limit_is_capped_and_continues_with_cursor() {
    let repo = GitRepo::init("diff-cap");
    for index in 0..205 {
        repo.write(&format!("files/f{index:03}.txt"), "base\n");
    }
    repo.commit("base");
    let rig = new_rig(&repo.root, MockTurnScript::default()).await;
    for index in 0..205 {
        repo.write(&format!("files/f{index:03}.txt"), "base\nchanged\n");
    }
    let router = build_router(rig.state.clone());
    let base = format!("/api/projects/{}/diff", rig.project_id);

    let first = router_http(&router, bearer(req("GET", &base), TOKEN)).await;
    let (status, _, first) = response_json(first).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["files"].as_array().map(Vec::len), Some(200));
    assert_eq!(first["has_more"], json!(true), "{first}");
    assert_eq!(first["next_cursor"], json!("200"), "{first}");
    assert_eq!(first["total_files"], json!(205));

    let second = router_http(
        &router,
        bearer(req("GET", &format!("{base}?cursor=200")), TOKEN),
    )
    .await;
    let (status, _, second) = response_json(second).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["files"].as_array().map(Vec::len), Some(5));
    assert_eq!(second["has_more"], json!(false), "{second}");
}

// WP-7: a single-file diff whose patch exceeds the response ceiling is refused with 413.
#[tokio::test]
async fn diff_refuses_a_patch_larger_than_the_response_ceiling() {
    let repo = GitRepo::init("diff-size");
    repo.write("huge.txt", "base\n");
    repo.commit("base");
    let rig = new_rig(&repo.root, MockTurnScript::default()).await;
    repo.write("huge.txt", &"x".repeat(5 * 1024 * 1024));
    let router = build_router(rig.state.clone());
    let base = format!("/api/projects/{}/diff", rig.project_id);
    let (status, _, body) =
        response_json(router_http(&router, bearer(req("GET", &base), TOKEN)).await).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(body["code"], json!("payload_too_large"), "{body}");
}

// WP-7: hammering diff with one token hits the token bucket and answers 429.
#[tokio::test]
async fn diff_rate_limits_a_hammering_token() {
    let repo = GitRepo::init("diff-429");
    repo.write("file.txt", "base\n");
    repo.commit("base");
    let rig = new_rig(&repo.root, MockTurnScript::default()).await;
    repo.write("file.txt", "base\nchanged\n");
    let router = build_router(rig.state.clone());
    let base = format!("/api/projects/{}/diff", rig.project_id);
    let mut limited_body = None;
    for _ in 0..64 {
        let response = router_http(&router, bearer(req("GET", &base), TOKEN)).await;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            let (_, _, body) = response_json(response).await;
            limited_body = Some(body);
            break;
        }
        assert_eq!(response.status(), StatusCode::OK);
    }
    let body = limited_body.expect("hammering diff must eventually return 429");
    assert_eq!(body["code"], json!("rate_limited"), "{body}");
}

// Worktree configuration API reads normalized fields, writes atomically while preserving unrelated
// document content, drops trust for edited actions and rejects escaping paths.
#[cfg(unix)]
#[tokio::test]
async fn worktree_config_api_round_trip_and_path_rejection() {
    use braid_core::trust::{TrustStore, canonical_sha256};
    use braid_protocol::domain::QuickActionCommand;

    let repo = GitRepo::init("worktree-config");
    repo.write(
        ".braid/config.toml",
        r#"# keep this comment
permission_mode = "supervised"

[[quick_actions]]
action_id = "fmt"
command = "echo"
args = ["fmt"]
cwd = "."

[[setup_actions]]
action_id = "setup"
command = "echo"
args = ["setup"]
cwd = "."
"#,
    );
    repo.commit("declare config");
    let rig = new_rig(&repo.root, MockTurnScript::default()).await;

    let setup_command = QuickActionCommand {
        action_id: "setup".to_owned(),
        command: "echo".to_owned(),
        args: vec!["setup".to_owned()],
        cwd: ".".to_owned(),
        ..Default::default()
    };
    let setup_digest = canonical_sha256("setup", std::slice::from_ref(&setup_command));
    TrustStore::new(&rig.state.trust_store_path)
        .trust(&repo.root, "setup", &setup_digest)
        .expect("seed trust");

    let config_uri = format!("/api/projects/{}/worktree-config", rig.project_id);
    let (status, _, body) =
        response_json(http(&rig.state, bearer(req("GET", &config_uri), TOKEN)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["copy"], json!([]));
    assert_eq!(body["shared_directories"], json!([]));
    assert_eq!(body["setup_startup"], json!("wait"));
    assert_eq!(body["editable"], json!(true));
    assert_eq!(body["setup_actions"][0]["action_id"], json!("setup"));
    assert_eq!(body["setup_actions"][0]["trust"], json!("trusted"));
    assert_eq!(body["archive_actions"], json!([]));

    let archive_command = json!({
        "action_id": "cleanup",
        "command": "echo",
        "args": ["cleanup"],
        "cwd": ".",
        "env": {},
    });
    let update = json!({
        "copy": ["env", "./data"],
        "shared_directories": ["cache"],
        "setup_startup": "immediate",
        "setup_actions": [{
            "action_id": "setup",
            "command": "echo",
            "args": ["setup"],
            "cwd": ".",
            "env": {},
        }],
        "archive_actions": [archive_command],
    });
    let request = Request::builder()
        .method("PUT")
        .uri(&config_uri)
        .header("content-type", "application/json")
        .body(Body::from(update.to_string()))
        .expect("put request");
    let (status, _, body) = response_json(http(&rig.state, bearer(request, TOKEN)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["copy"], json!(["env", "data"]));
    assert_eq!(body["shared_directories"], json!(["cache"]));
    assert_eq!(body["setup_startup"], json!("immediate"));
    assert_eq!(body["setup_actions"][0]["trust"], json!("untrusted"));
    assert_eq!(body["archive_actions"][0]["action_id"], json!("cleanup"));
    assert_eq!(body["archive_actions"][0]["trust"], json!("untrusted"));
    assert_eq!(body["editable"], json!(true));

    let written =
        std::fs::read_to_string(repo.root.join(".braid/config.toml")).expect("read written config");
    assert!(written.contains("# keep this comment"), "{written}");
    assert!(written.contains("permission_mode"), "{written}");
    assert!(written.contains("[[quick_actions]]"), "{written}");
    assert!(written.contains("action_id = \"fmt\""), "{written}");
    assert!(written.contains("[[archive_actions]]"), "{written}");

    let patch = Request::builder()
        .method("PATCH")
        .uri(&config_uri)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "setup_startup": "wait" }).to_string()))
        .expect("patch request");
    let (status, _, body) = response_json(http(&rig.state, bearer(patch, TOKEN)).await).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["setup_startup"], json!("wait"));
    assert_eq!(body["copy"], json!(["env", "data"]));
    assert_eq!(body["archive_actions"][0]["action_id"], json!("cleanup"));

    let before = std::fs::read_to_string(repo.root.join(".braid/config.toml"))
        .expect("read config before rejection");
    for bad_copy in [
        json!(["../escape"]),
        json!(["/abs"]),
        json!([".git/config"]),
        json!([""]),
    ] {
        let request = Request::builder()
            .method("PUT")
            .uri(&config_uri)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "copy": bad_copy }).to_string()))
            .expect("bad put request");
        let (status, _, body) = response_json(http(&rig.state, bearer(request, TOKEN)).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], json!("validation_failed"), "{body}");
    }
    assert_eq!(
        std::fs::read_to_string(repo.root.join(".braid/config.toml"))
            .expect("read config after rejection"),
        before,
        "a rejected path must not rewrite the config"
    );

    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(req("GET", "/api/projects/missing/worktree-config"), TOKEN),
        )
        .await,
    )
    .await;
    assert_error(status, &body, "not_found", "missing project");

    let plain_dir = TempDir::new().expect("plain dir");
    let plain = rig
        .storage
        .create_project(
            "Plain",
            &plain_dir
                .path()
                .canonicalize()
                .expect("canonical plain")
                .to_string_lossy(),
            "main",
        )
        .await
        .expect("plain project");
    let (status, _, body) = response_json(
        http(
            &rig.state,
            bearer(
                req(
                    "GET",
                    &format!("/api/projects/{}/worktree-config", plain.project_id),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_error(status, &body, "invalid_state", "non-repo project");
    rig.handle.shutdown().await;
}
