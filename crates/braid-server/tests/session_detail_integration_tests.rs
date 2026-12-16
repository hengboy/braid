//! Cross-boundary integration coverage for the server session-detail boundary.
//!
//! One suite drives the confined workspace file route through the public Axum router and the
//! thread snapshot boundary through the real WebSocket control plane. Traceability: REQ-007,
//! REQ-015, REQ-017 and REQ-023.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::now_ms;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    ApprovalKind, ApprovalRequest, DeliveryIntent, DispatchMode, InteractionMode, PermissionMode,
    SubagentCapabilities, SubagentItemKind, UserMessage,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};
use braid_server::{
    ServerCollaborators, ServerConfig, ServerHandle, ServerState, build_router, serve,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::Request as WsRequest;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ORIGIN: &str = "http://localhost:5173";
const CHILD_ID: &str = "subagent-ws";

/// A one-pixel PNG kept byte-for-byte so the exactness check compares the whole body.
fn png_bytes() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x9b, 0x36, 0x7c, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
}

struct Rig {
    _data_dir: TempDir,
    outer_dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    runtime: RuntimeHandle,
    provider: Arc<MockProvider>,
    thread_id: String,
    workspace_id: String,
    workspace_root: PathBuf,
}

fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture parent");
    }
    std::fs::write(&path, bytes).expect("write fixture");
    path
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..600 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn child_script() -> MockTurnScript {
    MockTurnScript {
        events: vec![
            NormalizedAgentEvent::SubagentStarted {
                subagent_id: CHILD_ID.to_owned(),
                parent_tool_call_id: Some("call-child".to_owned()),
                title: "Explore the route".to_owned(),
                prompt: "Inspect the file route".to_owned(),
                capabilities: SubagentCapabilities {
                    native_child_events: true,
                    steer: true,
                    cancel: true,
                    child_approval: true,
                    session_fork: false,
                },
            },
            NormalizedAgentEvent::SubagentItem {
                subagent_id: CHILD_ID.to_owned(),
                kind: SubagentItemKind::Message,
                text: "child first item".to_owned(),
                blob_sha256: None,
            },
            NormalizedAgentEvent::SubagentItem {
                subagent_id: CHILD_ID.to_owned(),
                kind: SubagentItemKind::Tool,
                text: "child second item".to_owned(),
                blob_sha256: None,
            },
            NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id: CHILD_ID.to_owned(),
                request_id: "child-request".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("shell".to_owned()),
                    command: Some("rm -rf build".to_owned()),
                    payload: json!({}),
                },
            },
        ],
        hold_until_cancel: true,
        ..Default::default()
    }
}

async fn new_rig(script: MockTurnScript) -> Rig {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let label = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let data_dir = TempDir::new().expect("temp data dir");
    let outer_dir = TempDir::new().expect("temp workspace parent");
    let project_root = outer_dir.path().join("workspace");
    std::fs::create_dir_all(&project_root).expect("create workspace root");
    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage opens");
    let blobs = BlobStore::new(data_dir.path().join("blobs"));
    let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
    let pairing = PairingStore::new(data_dir.path().join("pairing_codes.json"));
    let identity =
        HostIdentity::load_or_create(&data_dir.path().join("host.json")).expect("host identity");
    let provider = Arc::new(MockProvider::new(
        "codex",
        braid_protocol::host::ProviderCapabilities {
            supports_subagent_events: true,
            supports_child_approval: true,
            ..Default::default()
        },
    ));
    provider.queue_turn(script);
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let trust_store_path = data_dir.path().join("trusted_actions.json");
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            trust_store_path: trust_store_path.clone(),
            ..RuntimeConfig::default()
        },
    )
    .await
    .expect("runtime spawns");
    let project = storage
        .create_project(
            "Session Detail",
            project_root.to_str().expect("utf8 root"),
            "main",
        )
        .await
        .expect("project created");
    let response = runtime
        .submit(CommandEnvelope {
            command_id: format!("thread-create-{label}"),
            command: Command::ThreadCreate(ThreadCreateParams {
                project_id: project.project_id.clone(),
                title: "detail thread".to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        })
        .await
        .expect("thread create answers");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let thread = storage
        .get_thread(&thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    let workspace = storage
        .get_workspace(&thread.workspace_id)
        .await
        .expect("workspace lookup")
        .expect("workspace exists");
    let workspace_root =
        std::fs::canonicalize(&workspace.worktree_path).expect("canonical workspace root");

    let mut config = ServerConfig::loopback();
    config.bind = "127.0.0.1:0".parse().expect("loopback bind");
    config.allowed_origins = vec![ORIGIN.to_owned()];
    let collaborators = ServerCollaborators {
        trust_store_path,
        allowed_project_roots: vec![project_root.clone()],
        data_dir: data_dir.path().to_path_buf(),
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
    Rig {
        _data_dir: data_dir,
        outer_dir,
        state,
        storage,
        runtime,
        provider,
        thread_id,
        workspace_id: thread.workspace_id,
        workspace_root,
    }
}

async fn submit_message(rig: &Rig, text: &str) {
    let response = rig
        .runtime
        .submit(CommandEnvelope {
            command_id: format!("msg-{}-{}", text.len(), now_ms()),
            command: Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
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
                confirmed_path_grants: Vec::new(),
            }),
        })
        .await
        .expect("message submit answers");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
}

fn query_value(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

struct FileResponse {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

async fn file_get(rig: &Rig, path: &str) -> FileResponse {
    let uri = format!(
        "/api/workspaces/{}/file?path={}",
        rig.workspace_id,
        query_value(path)
    );
    let mut request = Request::builder()
        .method("GET")
        .uri(&uri)
        .body(Body::empty())
        .expect("file request");
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {TOKEN}")).expect("bearer header"),
    );
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    let response = build_router(rig.state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("file body")
        .to_vec();
    FileResponse {
        status,
        headers,
        bytes,
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn assert_protective(headers: &HeaderMap, label: &str) {
    assert_eq!(
        header(headers, "x-content-type-options"),
        Some("nosniff"),
        "{label}: must pin the content type"
    );
    assert_eq!(
        header(headers, "content-security-policy"),
        Some("sandbox"),
        "{label}: must sandbox any rendered content"
    );
    assert_eq!(
        header(headers, "cache-control"),
        Some("no-store"),
        "{label}: previews must not be cached"
    );
}

struct WsClient {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    events: Vec<Value>,
}

impl WsClient {
    fn new(ws: WebSocketStream<MaybeTlsStream<TcpStream>>) -> Self {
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
}

async fn connect(handle: &ServerHandle) -> WsClient {
    let addr = handle.addr();
    let auth = format!("auth.{TOKEN}");
    let request = WsRequest::builder()
        .uri(format!("ws://{addr}/ws/rpc"))
        .header("Host", addr.to_string())
        .header("Origin", ORIGIN)
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Sec-WebSocket-Protocol", format!("braid.v1, {auth}"))
        .body(())
        .expect("handshake request");
    let (ws, _) = connect_async(request).await.expect("upgrade succeeds");
    WsClient::new(ws)
}

async fn rpc(client: &mut WsClient, id: u64, method: &str, params: Value) -> Value {
    client
        .send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
        .await;
    client.response(id, method).await
}

/// The routed preview serves safe bytes with the protective header set, downgrades an active
/// type to an attachment, and refuses a path escaping the workspace without returning bytes.
#[tokio::test]
async fn file_route_serves_a_confined_preview_and_refuses_traversal() {
    let rig = new_rig(MockTurnScript::default()).await;
    let text = "preview text line\nsecond line\n".as_bytes().to_vec();
    let png = png_bytes();
    write_file(&rig.workspace_root, "preview.txt", &text);
    write_file(&rig.workspace_root, "image.png", &png);
    write_file(
        &rig.workspace_root,
        "page.html",
        b"<html><script>alert(1)</script></html>",
    );

    let plain = file_get(&rig, "preview.txt").await;
    assert_eq!(
        plain.status,
        StatusCode::OK,
        "text preview: {}",
        String::from_utf8_lossy(&plain.bytes)
    );
    assert_eq!(
        header(&plain.headers, "content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_protective(&plain.headers, "text preview");
    assert_eq!(plain.bytes, text, "text bytes must be exact");

    let image = file_get(&rig, "image.png").await;
    assert_eq!(image.status, StatusCode::OK);
    assert_eq!(header(&image.headers, "content-type"), Some("image/png"));
    assert_protective(&image.headers, "image preview");
    assert_eq!(image.bytes, png, "image bytes must be exact");

    let active = file_get(&rig, "page.html").await;
    assert_eq!(active.status, StatusCode::OK);
    assert_eq!(
        header(&active.headers, "content-type"),
        Some("application/octet-stream"),
        "active content must never be served as a renderable type"
    );
    assert!(
        header(&active.headers, "content-disposition")
            .is_some_and(|value| value.to_ascii_lowercase().contains("attachment")),
        "active content must be offered as a download"
    );
    assert_protective(&active.headers, "active attachment");

    let secret = b"TRAVERSAL_SECRET_DO_NOT_LEAK";
    std::fs::write(rig.outer_dir.path().join("outside.txt"), secret).expect("outside fixture");
    let traversal = file_get(&rig, "../outside.txt").await;
    assert!(
        traversal.status.is_client_error(),
        "traversal must be refused, got {}",
        traversal.status
    );
    assert!(
        !traversal
            .bytes
            .windows(secret.len())
            .any(|window| window == secret),
        "a refusal must not return protected bytes"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let target = rig.outer_dir.path().join("symlink.txt");
        std::fs::write(&target, b"SYMLINK_SECRET_DO_NOT_LEAK").expect("symlink target");
        symlink(&target, rig.workspace_root.join("escape.txt")).expect("escape symlink");
        let escaped = file_get(&rig, "escape.txt").await;
        assert!(
            escaped.status.is_client_error(),
            "a symlink escaping the workspace must be refused"
        );
        assert!(
            !escaped
                .bytes
                .windows(b"SYMLINK_SECRET_DO_NOT_LEAK".len())
                .any(|window| window == b"SYMLINK_SECRET_DO_NOT_LEAK"),
            "a symlink refusal must not return protected bytes"
        );
    }
}

/// A parent subscription carries the subagent summaries, the ordered child history and the pending
/// child approval, and the decision travels back through the same approval channel.
#[tokio::test]
async fn ws_snapshot_carries_subagent_summary_history_and_child_approval() {
    let rig = new_rig(child_script()).await;
    submit_message(&rig, "launch a child").await;
    let child_ready = wait_until(|| async {
        rig.storage
            .get_subagent(CHILD_ID)
            .await
            .ok()
            .flatten()
            .is_some_and(|run| run.item_count >= 2 && run.status.as_str() == "running")
    })
    .await;
    assert!(child_ready, "the child run never streamed both items");
    let approval_ready = wait_until(|| async {
        rig.storage
            .list_pending_approvals(&rig.thread_id)
            .await
            .map(|approvals| {
                approvals
                    .iter()
                    .any(|approval| approval.subagent_id.as_deref() == Some(CHILD_ID))
            })
            .unwrap_or(false)
    })
    .await;
    assert!(approval_ready, "the child approval was never persisted");

    let handle = serve(rig.state.clone()).await.expect("serve");
    let mut ws = connect(&handle).await;
    let snapshot = rpc(
        &mut ws,
        1,
        "thread.subscribe",
        json!({ "thread_id": rig.thread_id, "last_seq": 0 }),
    )
    .await;

    let runs = snapshot["subagents"]
        .as_array()
        .expect("the snapshot must list child runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["subagent_id"], json!(CHILD_ID));
    assert_eq!(runs[0]["thread_id"], json!(rig.thread_id));
    assert_eq!(runs[0]["status"], json!("running"));
    assert_eq!(runs[0]["item_count"], json!(2));
    assert_eq!(runs[0]["capabilities"]["child_approval"], json!(true));

    let approvals = snapshot["approvals"]
        .as_array()
        .expect("the snapshot must list approvals");
    let child = approvals
        .iter()
        .find(|approval| approval["subagent_id"] == json!(CHILD_ID))
        .expect("the child approval must be visible on the parent stream");
    assert_eq!(child["status"], json!("pending"));
    assert_eq!(child["thread_id"], json!(rig.thread_id));
    let approval_id = child["approval_id"]
        .as_str()
        .expect("approval id")
        .to_owned();

    let history = rpc(
        &mut ws,
        2,
        "subagent_history",
        json!({ "thread_id": rig.thread_id, "subagent_id": CHILD_ID }),
    )
    .await;
    let items = history["items"].as_array().expect("ordered child history");
    assert_eq!(items.len(), 2);
    let sequences: Vec<i64> = items
        .iter()
        .map(|item| item["sequence"].as_i64().expect("sequence"))
        .collect();
    assert_eq!(sequences, vec![1, 2], "history must stay sequence-ordered");
    assert_eq!(items[0]["text"], json!("child first item"));

    let resolved = rpc(
        &mut ws,
        3,
        "approval_respond",
        json!({
            "thread_id": rig.thread_id,
            "approval_id": approval_id,
            "decision": { "outcome": "approved" }
        }),
    )
    .await;
    assert_eq!(resolved["status"], json!("accepted"), "{resolved}");
    assert_eq!(
        resolved["data"]["status"],
        json!("approved"),
        "the child decision must resolve through the shared channel: {resolved}"
    );
    assert!(
        wait_until(|| async { !rig.provider.approval_decisions().is_empty() }).await,
        "the resolved child approval must reach the provider"
    );

    handle.shutdown().await;
    rig.runtime.shutdown().await;
}
