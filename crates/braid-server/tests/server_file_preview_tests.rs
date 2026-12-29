//! Behavior coverage for the confined, read-only workspace and project file-preview HTTP routes.
//!
//! Traceability: REQ-003 / AC-007, AC-008 and the workspace route's refusal and preview rules.
//! Every case drives the public Axum router with a Bearer credential and a real temporary
//! workspace; no product module is called directly.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderRegistry, SteerAck, SteerInput,
    TurnContext, TurnHandle, UserInputAnswers,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_git::{GitWorkspace, GitWorkspaceConfig};
use braid_protocol::domain::{
    ApprovalDecision, InteractionMode, PermissionMode, WorkspaceCommitResult, WorkspaceKind,
    WorkspaceMode, WorkspacePushResult, WorkspaceStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus, ProviderSummary,
};
use braid_protocol::http::{AgentExtensionEntry, AgentExtensionKind, AgentExtensionSource};
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus, ThreadCreateParams};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ORIGIN: &str = "http://localhost:5173";
const MIB: usize = 1024 * 1024;
const PREVIEW_CEILING: usize = 2 * MIB;

const TRAVERSAL_SECRET: &[u8] = b"TRAVERSAL_SECRET_DO_NOT_LEAK";
const SYMLINK_SECRET: &[u8] = b"SYMLINK_SECRET_DO_NOT_LEAK";
const DATA_DIR_SECRET: &[u8] = b"DATA_DIR_SECRET_DO_NOT_LEAK";
const FOREIGN_SECRET: &[u8] = b"FOREIGN_WORKSPACE_SECRET_DO_NOT_LEAK";
const OVERSIZE_SENTINEL: &[u8] = b"OVERSIZE_SENTINEL_DO_NOT_LEAK";

/// A one-pixel PNG, kept byte-for-byte so the exactness check can compare the whole body.
fn png_bytes() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x9b, 0x36, 0x7c, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
}

fn utf8_text() -> Vec<u8> {
    "hello from the workspace\nsecond line — café ☕\n"
        .as_bytes()
        .to_vec()
}

/// Deliberately invalid UTF-8 so the route must choose the attachment path, not text.
fn binary_bytes() -> Vec<u8> {
    vec![
        0xff, 0xfe, 0x00, 0x80, 0x81, 0x0a, 0x7f, 0xc3, 0x28, 0x00, 0xff,
    ]
}

struct Rig {
    _data_dir: TempDir,
    _outer_dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    runtime: RuntimeHandle,
    project_id: String,
    workspace_id: String,
    workspace_root: PathBuf,
    project_root: PathBuf,
    data_dir: PathBuf,
}

/// A test provider that delegates to a mock and exposes protocol-discovered extensions.
struct ProtocolExtensionProvider {
    inner: MockProvider,
    extensions: Vec<AgentExtensionEntry>,
}

#[async_trait::async_trait]
impl ProviderAdapter for ProtocolExtensionProvider {
    fn provider_id(&self) -> &'static str {
        self.inner.provider_id()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    fn agent_extensions(&self) -> Vec<AgentExtensionEntry> {
        self.extensions.clone()
    }

    async fn probe_health(&self) -> ProviderHealth {
        self.inner.probe_health().await
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        self.inner.list_models().await
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: tokio::sync::mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        self.inner.start_turn(ctx, tx).await
    }

    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.inner.steer_turn(handle, input).await
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        self.inner.cancel(handle).await
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        self.inner
            .respond_approval(handle, request_id, decision)
            .await
    }

    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        self.inner
            .respond_user_input(handle, request_id, answers)
            .await
    }
}

/// A registry over arbitrary test provider adapters.
struct TestProviderRegistry {
    providers: Vec<Arc<dyn ProviderAdapter>>,
}

impl ProviderRegistry for TestProviderRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        self.providers
            .iter()
            .find(|provider| provider.provider_id() == provider_id)
            .cloned()
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        self.providers
            .iter()
            .map(|provider| ProviderSummary {
                provider_id: provider.provider_id().to_owned(),
                display_name: provider.provider_id().to_owned(),
                version: None,
                health: ProviderHealth {
                    status: ProviderHealthStatus::Ready,
                    detail: None,
                },
                capabilities: provider.capabilities(),
                models: Vec::new(),
                catalog_is_authoritative: true,
            })
            .collect()
    }
}

fn write_file(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create fixture parent");
    }
    std::fs::write(&path, bytes).expect("write fixture");
    path
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

async fn create_thread(
    storage: &Storage,
    runtime: &RuntimeHandle,
    project_id: &str,
    title: &str,
) -> (String, String) {
    create_thread_with_mode(storage, runtime, project_id, title, None).await
}

async fn create_thread_with_mode(
    storage: &Storage,
    runtime: &RuntimeHandle,
    project_id: &str,
    title: &str,
    workspace_mode: Option<WorkspaceMode>,
) -> (String, String) {
    let response = runtime
        .submit(CommandEnvelope {
            command_id: format!("create-{title}-{}", now_ms()),
            command: Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: title.to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode,
                worktree_base_branch: None,
            }),
        })
        .await
        .expect("thread create accepted");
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

async fn new_rig() -> Rig {
    new_rig_with_providers(Vec::new()).await
}

async fn new_rig_with_providers(extra: Vec<Arc<dyn ProviderAdapter>>) -> Rig {
    let data_dir = TempDir::new().expect("temp data dir");
    let outer_dir = TempDir::new().expect("temp workspace parent");
    let project_root = outer_dir.path().join("workspace");
    std::fs::create_dir_all(&project_root).expect("create workspace root");
    let canonical_data = std::fs::canonicalize(data_dir.path()).expect("canonical data dir");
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
    let providers: Arc<dyn ProviderRegistry> = if extra.is_empty() {
        Arc::new(MockRegistry::new(vec![Arc::new(MockProvider::new(
            "codex",
            Default::default(),
        ))]))
    } else {
        let mut registered: Vec<Arc<dyn ProviderAdapter>> =
            vec![Arc::new(MockProvider::new("codex", Default::default()))];
        registered.extend(extra);
        Arc::new(TestProviderRegistry {
            providers: registered,
        })
    };
    let trust_store_path = data_dir.path().join("trusted_actions.json");
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            trust_store_path: trust_store_path.clone(),
            ..RuntimeConfig::default()
        },
        RuntimePorts::default(),
    )
    .await
    .expect("runtime spawns");
    let project = storage
        .create_project(
            "Preview Rig",
            project_root.to_str().expect("utf8 root"),
            "main",
        )
        .await
        .expect("project created");
    let project_root = std::fs::canonicalize(&project.root_path).expect("canonical project root");
    let (_, workspace_id) =
        create_thread(&storage, &runtime, &project.project_id, "preview-thread").await;
    let workspace = storage
        .get_workspace(&workspace_id)
        .await
        .expect("read workspace")
        .expect("workspace exists");
    let workspace_root =
        std::fs::canonicalize(&workspace.worktree_path).expect("canonical workspace root");

    let mut config = ServerConfig::loopback();
    config.bind = "127.0.0.1:0".parse().expect("loopback bind");
    config.allowed_origins = vec![ORIGIN.to_owned()];
    let collaborators = ServerCollaborators {
        trust_store_path,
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
        _outer_dir: outer_dir,
        state,
        storage,
        runtime,
        project_id: project.project_id,
        workspace_id,
        workspace_root,
        project_root,
        data_dir: canonical_data,
    }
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
    json: Value,
}

async fn file_get(rig: &Rig, workspace_id: &str, path: Option<&str>) -> FileResponse {
    file_get_on(&rig.state, workspace_id, path).await
}

async fn file_get_on(
    state: &Arc<ServerState>,
    workspace_id: &str,
    path: Option<&str>,
) -> FileResponse {
    let uri = match path {
        Some(path) => format!(
            "/api/workspaces/{workspace_id}/file?path={}",
            query_value(path)
        ),
        None => format!("/api/workspaces/{workspace_id}/file"),
    };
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
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("file body")
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    FileResponse {
        status,
        headers,
        bytes,
        json,
    }
}

async fn project_file_get(rig: &Rig, project_id: &str, path: Option<&str>) -> FileResponse {
    project_file_get_on(&rig.state, project_id, path).await
}

async fn project_file_get_on(
    state: &Arc<ServerState>,
    project_id: &str,
    path: Option<&str>,
) -> FileResponse {
    let uri = match path {
        Some(path) => format!("/api/projects/{project_id}/file?path={}", query_value(path)),
        None => format!("/api/projects/{project_id}/file"),
    };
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
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("file body")
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    FileResponse {
        status,
        headers,
        bytes,
        json,
    }
}

async fn repository_get_on(state: &Arc<ServerState>, project_id: &str) -> FileResponse {
    let mut request = Request::builder()
        .method("GET")
        .uri(format!("/api/projects/{project_id}/repository"))
        .body(Body::empty())
        .expect("repository request");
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
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("repository body")
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    FileResponse {
        status,
        headers,
        bytes,
        json,
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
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

fn assert_refusal(response: &FileResponse, label: &str, allowed: &[&str], secrets: &[&[u8]]) {
    assert!(
        response.status.is_client_error(),
        "{label}: expected a 4xx refusal, got {}: {}",
        response.status,
        String::from_utf8_lossy(&response.bytes)
    );
    let code = response.json["code"].as_str().unwrap_or("<none>");
    assert!(
        allowed.contains(&code),
        "{label}: expected a canonical code in {allowed:?}, got {code}: {}",
        String::from_utf8_lossy(&response.bytes)
    );
    for secret in secrets {
        assert!(
            !contains(&response.bytes, secret),
            "{label}: a refusal must not return protected file bytes"
        );
    }
}

// AC-010: traversal, symlink escape, data_dir, unknown/deleted workspace, missing query,
// directory and non-regular targets are all refused as canonical errors with no file bytes.
#[cfg(unix)]
#[tokio::test]
async fn file_route_refuses_every_escape_and_invalid_target() {
    use std::os::unix::fs::symlink;

    let rig = new_rig().await;
    let root = rig.workspace_root.clone();
    let workspace = rig.workspace_id.clone();
    let canonical_codes = &["forbidden", "not_found", "invalid_state"];

    // A real file outside the workspace backs both the traversal and the symlink case.
    let outside = rig._outer_dir.path().join("outside-secret.txt");
    std::fs::write(&outside, TRAVERSAL_SECRET).expect("outside fixture");
    write_file(&root, "preview.txt", b"inside\n");

    let traversal = file_get(&rig, &workspace, Some("../outside-secret.txt")).await;
    assert_refusal(
        &traversal,
        "parent traversal",
        canonical_codes,
        &[TRAVERSAL_SECRET, b"inside\n"],
    );

    let link_target = rig._outer_dir.path().join("symlink-secret.txt");
    std::fs::write(&link_target, SYMLINK_SECRET).expect("symlink target fixture");
    let link = root.join("escape.txt");
    symlink(&link_target, &link).expect("symlink outside workspace");
    let symlink_response = file_get(&rig, &workspace, Some("escape.txt")).await;
    assert_refusal(
        &symlink_response,
        "symlink escape",
        canonical_codes,
        &[SYMLINK_SECRET],
    );

    let data_secret = rig.data_dir.join("secret.txt");
    std::fs::write(&data_secret, DATA_DIR_SECRET).expect("data dir fixture");
    let data_response = file_get(&rig, &workspace, Some(data_secret.to_str().expect("utf8"))).await;
    assert_refusal(
        &data_response,
        "path under data_dir",
        canonical_codes,
        &[DATA_DIR_SECRET],
    );

    let unknown = file_get(&rig, "workspace-that-does-not-exist", Some("preview.txt")).await;
    assert_refusal(
        &unknown,
        "unknown workspace",
        canonical_codes,
        &[b"inside\n"],
    );

    let missing = file_get(&rig, &workspace, None).await;
    assert_refusal(
        &missing,
        "missing path query",
        &[
            "validation_failed",
            "invalid_request",
            "forbidden",
            "not_found",
            "invalid_state",
        ],
        &[b"inside\n"],
    );

    std::fs::create_dir_all(root.join("a-directory")).expect("directory fixture");
    let directory = file_get(&rig, &workspace, Some("a-directory")).await;
    assert_refusal(&directory, "directory target", canonical_codes, &[]);

    let fifo = root.join("a-fifo");
    let mkfifo = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("spawn mkfifo");
    assert!(mkfifo.success(), "mkfifo fixture must succeed");
    let non_regular = file_get(&rig, &workspace, Some("a-fifo")).await;
    assert_refusal(&non_regular, "non-regular target", canonical_codes, &[]);

    // A workspace whose owning project was deleted no longer resolves.
    let disposable_root = TempDir::new().expect("deleted workspace root");
    let disposable = rig
        .storage
        .create_project(
            "Disposable",
            disposable_root.path().to_str().expect("utf8"),
            "main",
        )
        .await
        .expect("disposable project");
    let (_, deleted_workspace) =
        create_thread(&rig.storage, &rig.runtime, &disposable.project_id, "doomed").await;
    rig.storage
        .delete_project(&disposable.project_id)
        .await
        .expect("delete project");
    let deleted = file_get(&rig, &deleted_workspace, Some("preview.txt")).await;
    assert_refusal(
        &deleted,
        "deleted workspace",
        canonical_codes,
        &[b"inside\n"],
    );
}

// Exactness: a path resolving to another workspace's root or files is refused with that
// workspace's bytes never crossing the boundary.
#[tokio::test]
async fn file_route_refuses_another_workspaces_root_and_files() {
    let rig = new_rig().await;
    let foreign_root_dir = TempDir::new().expect("foreign workspace root");
    let foreign_project = rig
        .storage
        .create_project(
            "Foreign",
            foreign_root_dir.path().to_str().expect("utf8"),
            "main",
        )
        .await
        .expect("foreign project");
    let (_, foreign_workspace) = create_thread(
        &rig.storage,
        &rig.runtime,
        &foreign_project.project_id,
        "foreign",
    )
    .await;
    let foreign_root =
        std::fs::canonicalize(foreign_root_dir.path()).expect("canonical foreign root");
    write_file(&foreign_root, "secret.txt", FOREIGN_SECRET);
    let foreign_file = foreign_root.join("secret.txt");

    let canonical_codes = &["forbidden", "not_found", "invalid_state"];
    let root_attempt = file_get(
        &rig,
        &rig.workspace_id,
        Some(foreign_root.to_str().expect("utf8")),
    )
    .await;
    assert_refusal(
        &root_attempt,
        "foreign workspace root",
        canonical_codes,
        &[FOREIGN_SECRET],
    );
    let file_attempt = file_get(
        &rig,
        &rig.workspace_id,
        Some(foreign_file.to_str().expect("utf8")),
    )
    .await;
    assert_refusal(
        &file_attempt,
        "foreign workspace file",
        canonical_codes,
        &[FOREIGN_SECRET],
    );
    assert_ne!(
        rig.workspace_id, foreign_workspace,
        "the two workspaces must be distinct"
    );
}

// AC-011: PNG and UTF-8 text are served with exact bytes and the three protective headers.
#[tokio::test]
async fn file_route_serves_png_and_text_with_protective_headers() {
    let rig = new_rig().await;
    let png = png_bytes();
    let text = utf8_text();
    write_file(&rig.workspace_root, "image.png", &png);
    write_file(&rig.workspace_root, "notes.txt", &text);

    let image = file_get(&rig, &rig.workspace_id, Some("image.png")).await;
    assert_eq!(
        image.status,
        StatusCode::OK,
        "image preview: {}",
        String::from_utf8_lossy(&image.bytes)
    );
    assert_eq!(
        header(&image.headers, "content-type"),
        Some("image/png"),
        "PNG must be announced as image/png"
    );
    assert_protective(&image.headers, "PNG preview");
    assert_eq!(image.bytes, png, "PNG bytes must be exact and unmodified");

    let plain = file_get(&rig, &rig.workspace_id, Some("notes.txt")).await;
    assert_eq!(
        plain.status,
        StatusCode::OK,
        "text preview: {}",
        String::from_utf8_lossy(&plain.bytes)
    );
    assert_eq!(
        header(&plain.headers, "content-type"),
        Some("text/plain; charset=utf-8"),
        "UTF-8 text must be announced with an explicit charset"
    );
    assert_protective(&plain.headers, "text preview");
    assert_eq!(plain.bytes, text, "text bytes must be exact and unmodified");
}

// AC-011 boundary: active types and binary bytes are downgraded to attachments, and a file above
// the fixed preview ceiling is refused without its body.
#[tokio::test]
async fn file_route_downgrades_active_and_binary_and_enforces_ceiling() {
    let rig = new_rig().await;
    let active = [
        (
            "page.html",
            b"<html><script>alert(1)</script></html>".as_slice(),
        ),
        (
            "icon.svg",
            b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".as_slice(),
        ),
        (
            "data.xml",
            b"<?xml version='1.0'?><root><x>1</x></root>".as_slice(),
        ),
        ("app.js", b"alert('active');".as_slice()),
    ];
    for (name, bytes) in active {
        write_file(&rig.workspace_root, name, bytes);
        let response = file_get(&rig, &rig.workspace_id, Some(name)).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{name} attachment: {}",
            String::from_utf8_lossy(&response.bytes)
        );
        assert_eq!(
            header(&response.headers, "content-type"),
            Some("application/octet-stream"),
            "{name} must never be served as a renderable active type"
        );
        assert!(
            header(&response.headers, "content-disposition")
                .is_some_and(|value| value.to_ascii_lowercase().contains("attachment")),
            "{name} must be offered as a download"
        );
        assert_protective(&response.headers, name);
        assert_eq!(
            response.bytes.as_slice(),
            bytes,
            "{name} bytes must be exact"
        );
    }

    let binary = binary_bytes();
    write_file(&rig.workspace_root, "blob.bin", &binary);
    let binary_response = file_get(&rig, &rig.workspace_id, Some("blob.bin")).await;
    assert_eq!(
        binary_response.status,
        StatusCode::OK,
        "binary attachment: {}",
        String::from_utf8_lossy(&binary_response.bytes)
    );
    assert_eq!(
        header(&binary_response.headers, "content-type"),
        Some("application/octet-stream"),
        "non-UTF-8 bytes must not be served as text"
    );
    assert!(
        header(&binary_response.headers, "content-disposition")
            .is_some_and(|value| value.to_ascii_lowercase().contains("attachment")),
        "non-UTF-8 bytes must be an attachment"
    );
    assert_protective(&binary_response.headers, "binary attachment");
    assert_eq!(binary_response.bytes, binary, "binary bytes must be exact");

    let mut oversized = vec![b'A'; PREVIEW_CEILING + 1];
    oversized[PREVIEW_CEILING + 1 - OVERSIZE_SENTINEL.len()..].copy_from_slice(OVERSIZE_SENTINEL);
    write_file(&rig.workspace_root, "huge.txt", &oversized);
    let too_large = file_get(&rig, &rig.workspace_id, Some("huge.txt")).await;
    assert_refusal(
        &too_large,
        "file above the 2 MiB ceiling",
        &["invalid_state", "payload_too_large", "validation_failed"],
        &[OVERSIZE_SENTINEL],
    );
    assert!(
        too_large.bytes.len() < 64 * 1024,
        "an oversize refusal must not stream the full body: {} bytes",
        too_large.bytes.len()
    );
}

// REQ-007 / AC-011: an isolated worktree checkout registered by the host lives under the managed
// worktrees root, which normally sits inside `data_dir`. Its files are still workspace files and
// must preview, while a non-workspace file under `data_dir` stays refused.
struct WorktreeRig {
    _data_dir: TempDir,
    _repo_dir: TempDir,
    state: Arc<ServerState>,
    runtime: RuntimeHandle,
    workspace_id: String,
    workspace_root: PathBuf,
    data_secret: PathBuf,
}

fn git_ok(root: &Path, home: &Path, args: &[&str]) -> std::process::Output {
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
    output
}

/// Run Git and return its trimmed stdout.
fn git_stdout(root: &Path, home: &Path, args: &[&str]) -> String {
    String::from_utf8(git_ok(root, home, args).stdout)
        .expect("utf8 git output")
        .trim()
        .to_owned()
}

async fn new_worktree_rig() -> WorktreeRig {
    let data_dir = TempDir::new().expect("temp data dir");
    let repo_dir = TempDir::new().expect("temp repo parent");
    let repo_root = repo_dir.path().join("workspace");
    let home = repo_dir.path().join("home");
    std::fs::create_dir_all(&repo_root).expect("create repo root");
    std::fs::create_dir_all(&home).expect("create git home");
    git_ok(&repo_root, &home, &["init", "-q", "-b", "main"]);
    git_ok(&repo_root, &home, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo_root.join("README.md"), "base\n").expect("write base file");
    git_ok(&repo_root, &home, &["add", "-A"]);
    git_ok(&repo_root, &home, &["commit", "-q", "-m", "base"]);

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
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![Arc::new(
        MockProvider::new("codex", Default::default()),
    )]));
    let trust_store_path = data_dir.path().join("trusted_actions.json");
    // The managed worktrees root is exactly the `data_dir` subtree the route used to refuse.
    let ports = RuntimePorts {
        git: Arc::new(GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: data_dir.path().join("worktrees"),
            previous_worktrees_roots: Vec::new(),
        })),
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
        ports,
    )
    .await
    .expect("runtime spawns");
    let project = storage
        .create_project(
            "Worktree Preview Rig",
            repo_root.to_str().expect("utf8 root"),
            "main",
        )
        .await
        .expect("project created");
    let _main = create_thread(&storage, &runtime, &project.project_id, "main-thread").await;
    let (_, workspace_id) = create_thread_with_mode(
        &storage,
        &runtime,
        &project.project_id,
        "worktree-preview",
        Some(WorkspaceMode::Worktree),
    )
    .await;
    let workspace = storage
        .get_workspace(&workspace_id)
        .await
        .expect("read workspace")
        .expect("workspace exists");
    assert_eq!(
        workspace.kind,
        braid_protocol::domain::WorkspaceKind::Worktree,
        "the fixture must register an isolated checkout"
    );
    let workspace_root =
        std::fs::canonicalize(&workspace.worktree_path).expect("canonical worktree root");
    let canonical_data = std::fs::canonicalize(data_dir.path()).expect("canonical data dir");
    assert!(
        workspace_root.starts_with(&canonical_data),
        "the managed worktree must live under data_dir: {}",
        workspace_root.display()
    );

    let mut config = ServerConfig::loopback();
    config.bind = "127.0.0.1:0".parse().expect("loopback bind");
    config.allowed_origins = vec![ORIGIN.to_owned()];
    let collaborators = ServerCollaborators {
        trust_store_path,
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
    let data_secret = data_dir.path().join("secret.txt");
    std::fs::write(&data_secret, DATA_DIR_SECRET).expect("data dir fixture");
    let data_secret = std::fs::canonicalize(&data_secret).expect("canonical data secret");
    WorktreeRig {
        _data_dir: data_dir,
        _repo_dir: repo_dir,
        state,
        runtime,
        workspace_id,
        workspace_root,
        data_secret,
    }
}

#[tokio::test]
async fn file_route_previews_a_registered_worktree_under_data_dir() {
    let rig = new_worktree_rig().await;
    let text = utf8_text();
    write_file(&rig.workspace_root, "notes.txt", &text);

    let preview = file_get_on(&rig.state, &rig.workspace_id, Some("notes.txt")).await;
    assert_eq!(
        preview.status,
        StatusCode::OK,
        "a registered worktree under data_dir must still preview: {}",
        String::from_utf8_lossy(&preview.bytes)
    );
    assert_eq!(
        header(&preview.headers, "content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_protective(&preview.headers, "worktree preview");
    assert_eq!(preview.bytes, text, "the worktree file bytes must be exact");

    let absolute = file_get_on(
        &rig.state,
        &rig.workspace_id,
        Some(
            rig.workspace_root
                .join("notes.txt")
                .to_str()
                .expect("utf8 path"),
        ),
    )
    .await;
    assert_eq!(
        absolute.status,
        StatusCode::OK,
        "an absolute path inside the checkout previews too: {}",
        String::from_utf8_lossy(&absolute.bytes)
    );

    // A file directly under data_dir but outside every workspace checkout is still refused.
    let outside = file_get_on(
        &rig.state,
        &rig.workspace_id,
        Some(rig.data_secret.to_str().expect("utf8 secret")),
    )
    .await;
    assert_refusal(
        &outside,
        "non-workspace file under data_dir",
        &["forbidden", "not_found", "invalid_state"],
        &[DATA_DIR_SECRET],
    );
    rig.runtime.shutdown().await;
}

// REQ-003 / AC-007, AC-008: project-root previews use the same confinement and content rules.
#[tokio::test]
async fn project_file_route_serves_text_image_and_absolute_paths() {
    let rig = new_rig().await;
    let text = utf8_text();
    let png = png_bytes();
    write_file(&rig.project_root, "notes.txt", &text);
    write_file(&rig.project_root, "image.png", &png);

    let plain = project_file_get(&rig, &rig.project_id, Some("notes.txt")).await;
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
    assert_protective(&plain.headers, "project text preview");
    assert_eq!(plain.bytes, text, "text bytes must be exact and unmodified");

    let absolute = project_file_get(
        &rig,
        &rig.project_id,
        Some(
            rig.project_root
                .join("notes.txt")
                .to_str()
                .expect("utf8 path"),
        ),
    )
    .await;
    assert_eq!(
        absolute.status,
        StatusCode::OK,
        "absolute path inside project root: {}",
        String::from_utf8_lossy(&absolute.bytes)
    );
    assert_eq!(absolute.bytes, text);

    let image = project_file_get(&rig, &rig.project_id, Some("image.png")).await;
    assert_eq!(
        image.status,
        StatusCode::OK,
        "image preview: {}",
        String::from_utf8_lossy(&image.bytes)
    );
    assert_eq!(header(&image.headers, "content-type"), Some("image/png"));
    assert!(
        !header(&image.headers, "content-disposition")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains("attachment"),
        "image preview must not force attachment"
    );
    assert_protective(&image.headers, "project image preview");
    assert_eq!(image.bytes, png, "PNG bytes must be exact and unmodified");
}

#[tokio::test]
async fn project_file_route_downgrades_active_and_invalid_utf8_and_enforces_ceiling() {
    let rig = new_rig().await;
    let active = [
        (
            "page.html",
            b"<html><script>alert(1)</script></html>".as_slice(),
        ),
        (
            "icon.svg",
            b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".as_slice(),
        ),
        ("app.js", b"alert('active');".as_slice()),
        ("data.xml", b"<?xml version='1.0'?><root/>".as_slice()),
    ];
    for (name, bytes) in active {
        write_file(&rig.project_root, name, bytes);
        let response = project_file_get(&rig, &rig.project_id, Some(name)).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{name} attachment: {}",
            String::from_utf8_lossy(&response.bytes)
        );
        assert_eq!(
            header(&response.headers, "content-type"),
            Some("application/octet-stream"),
            "{name} must never be served as a renderable active type"
        );
        assert!(
            header(&response.headers, "content-disposition")
                .is_some_and(|value| value.to_ascii_lowercase().contains("attachment")),
            "{name} must be offered as a download"
        );
        assert_protective(&response.headers, name);
        assert_eq!(
            response.bytes.as_slice(),
            bytes,
            "{name} bytes must be exact"
        );
    }

    let binary = binary_bytes();
    write_file(&rig.project_root, "blob.bin", &binary);
    let binary_response = project_file_get(&rig, &rig.project_id, Some("blob.bin")).await;
    assert_eq!(binary_response.status, StatusCode::OK);
    assert_eq!(
        header(&binary_response.headers, "content-type"),
        Some("application/octet-stream"),
        "invalid UTF-8 must not be served as text"
    );
    assert!(
        header(&binary_response.headers, "content-disposition")
            .is_some_and(|value| value.to_ascii_lowercase().contains("attachment")),
        "invalid UTF-8 must be an attachment"
    );
    assert_protective(&binary_response.headers, "binary attachment");
    assert_eq!(binary_response.bytes, binary);

    let exact = vec![b'B'; PREVIEW_CEILING];
    write_file(&rig.project_root, "exact.bin", &exact);
    let exact_response = project_file_get(&rig, &rig.project_id, Some("exact.bin")).await;
    assert_eq!(
        exact_response.status,
        StatusCode::OK,
        "exact 2 MiB file must be served: {}",
        String::from_utf8_lossy(&exact_response.bytes)
    );
    assert_eq!(exact_response.bytes.len(), PREVIEW_CEILING);

    let mut oversized = vec![b'A'; PREVIEW_CEILING + 1];
    oversized[PREVIEW_CEILING + 1 - OVERSIZE_SENTINEL.len()..].copy_from_slice(OVERSIZE_SENTINEL);
    write_file(&rig.project_root, "huge.bin", &oversized);
    let too_large = project_file_get(&rig, &rig.project_id, Some("huge.bin")).await;
    assert_eq!(
        too_large.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "oversized file must be refused with 413: {}",
        String::from_utf8_lossy(&too_large.bytes)
    );
    assert_eq!(
        too_large.json["code"].as_str(),
        Some("payload_too_large"),
        "oversized file must return canonical code: {}",
        too_large.json
    );
    assert!(
        !contains(&too_large.bytes, OVERSIZE_SENTINEL),
        "oversized refusal must not leak file bytes"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn project_file_route_refuses_escape_invalid_targets_and_bad_requests() {
    use std::os::unix::fs::symlink;

    let rig = new_rig().await;
    let root = rig.project_root.clone();
    let project = rig.project_id.clone();

    let outside = rig._outer_dir.path().join("outside-secret.txt");
    std::fs::write(&outside, TRAVERSAL_SECRET).expect("outside fixture");
    write_file(&root, "inside.txt", b"inside\n");

    let traversal = project_file_get(&rig, &project, Some("../outside-secret.txt")).await;
    assert_eq!(traversal.status, StatusCode::FORBIDDEN);
    assert_eq!(traversal.json["code"].as_str(), Some("forbidden"));
    assert!(!contains(&traversal.bytes, TRAVERSAL_SECRET));

    let foreign_file = outside.to_str().expect("utf8 outside");
    let absolute_outside = project_file_get(&rig, &project, Some(foreign_file)).await;
    assert_eq!(absolute_outside.status, StatusCode::FORBIDDEN);
    assert_eq!(absolute_outside.json["code"].as_str(), Some("forbidden"));
    assert!(!contains(&absolute_outside.bytes, TRAVERSAL_SECRET));
    assert!(
        !contains(&absolute_outside.bytes, b"outside-secret.txt"),
        "forbidden response must not echo the foreign path/body sentinel"
    );

    let link_target = rig._outer_dir.path().join("symlink-secret.txt");
    std::fs::write(&link_target, SYMLINK_SECRET).expect("symlink target fixture");
    symlink(&link_target, root.join("escape.txt")).expect("symlink outside project root");
    let symlink_response = project_file_get(&rig, &project, Some("escape.txt")).await;
    assert_eq!(symlink_response.status, StatusCode::FORBIDDEN);
    assert_eq!(symlink_response.json["code"].as_str(), Some("forbidden"));
    assert!(!contains(&symlink_response.bytes, SYMLINK_SECRET));

    std::fs::create_dir_all(root.join("a-directory")).expect("directory fixture");
    let directory = project_file_get(&rig, &project, Some("a-directory")).await;
    assert_eq!(directory.status, StatusCode::FORBIDDEN);
    assert_eq!(directory.json["code"].as_str(), Some("forbidden"));

    let root_itself =
        project_file_get(&rig, &project, Some(root.to_str().expect("utf8 root"))).await;
    assert_eq!(root_itself.status, StatusCode::FORBIDDEN);
    assert_eq!(root_itself.json["code"].as_str(), Some("forbidden"));

    let data_secret = rig.data_dir.join("secret.txt");
    std::fs::write(&data_secret, DATA_DIR_SECRET).expect("data dir fixture");
    let data_response =
        project_file_get(&rig, &project, Some(data_secret.to_str().expect("utf8"))).await;
    assert_eq!(data_response.status, StatusCode::FORBIDDEN);
    assert_eq!(data_response.json["code"].as_str(), Some("forbidden"));
    assert!(!contains(&data_response.bytes, DATA_DIR_SECRET));

    let missing = project_file_get(&rig, &project, None).await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    assert_eq!(missing.json["code"].as_str(), Some("validation_failed"));

    let unknown = project_file_get(&rig, "project-that-does-not-exist", Some("inside.txt")).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.json["code"].as_str(), Some("not_found"));

    let removed_root = TempDir::new().expect("removed project root");
    let removed_project = rig
        .storage
        .create_project(
            "Removed Root",
            removed_root.path().to_str().expect("utf8"),
            "main",
        )
        .await
        .expect("project created");
    std::fs::remove_dir_all(removed_root.path()).expect("remove project root");
    let removed = project_file_get(&rig, &removed_project.project_id, Some("missing.txt")).await;
    assert_eq!(removed.status, StatusCode::NOT_FOUND);
    assert_eq!(removed.json["code"].as_str(), Some("not_found"));
}

/// The repository probe follows the working tree: a plain directory answers false, `git init`
/// flips it to true without re-registering the project, a configured `origin` remote is reported,
/// and an unknown id is not found.
#[tokio::test]
async fn repository_route_reports_git_roots_and_plain_directories() {
    let rig = new_rig().await;

    let plain = repository_get_on(&rig.state, &rig.project_id).await;
    assert_eq!(plain.status, StatusCode::OK);
    assert_eq!(
        plain.json,
        json!({ "is_repository": false, "remote_url": null })
    );

    let home = TempDir::new().expect("git home");
    git_ok(&rig.project_root, home.path(), &["init", "-b", "main"]);

    let repository = repository_get_on(&rig.state, &rig.project_id).await;
    assert_eq!(repository.status, StatusCode::OK);
    assert_eq!(
        repository.json,
        json!({ "is_repository": true, "remote_url": null })
    );

    git_ok(
        &rig.project_root,
        home.path(),
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );

    let remoted = repository_get_on(&rig.state, &rig.project_id).await;
    assert_eq!(remoted.status, StatusCode::OK);
    assert_eq!(
        remoted.json,
        json!({
            "is_repository": true,
            "remote_url": "https://github.com/o/r.git",
        })
    );

    let unknown = repository_get_on(&rig.state, "project-that-does-not-exist").await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.json["code"].as_str(), Some("not_found"));
}

async fn push_get_on(state: &Arc<ServerState>, workspace_id: &str) -> FileResponse {
    let mut request = Request::builder()
        .method("GET")
        .uri(format!("/api/workspaces/{workspace_id}/push"))
        .body(Body::empty())
        .expect("push request");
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
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("push body")
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    FileResponse {
        status,
        headers,
        bytes,
        json,
    }
}

/// The push preview compares `HEAD` with the checkout's local `origin` ref, so seeded refs report
/// the commits, subjects and bounded page without a network fetch; an unknown workspace is 404.
#[tokio::test]
async fn push_route_reports_the_commits_ahead_of_origin() {
    let rig = new_rig().await;
    let home = TempDir::new().expect("git home");
    git_ok(
        &rig.project_root,
        home.path(),
        &["init", "-q", "-b", "main"],
    );
    git_ok(
        &rig.project_root,
        home.path(),
        &["config", "commit.gpgsign", "false"],
    );
    std::fs::write(rig.project_root.join("README.md"), "base\n").expect("write base file");
    git_ok(&rig.project_root, home.path(), &["add", "-A"]);
    git_ok(
        &rig.project_root,
        home.path(),
        &["commit", "-q", "-m", "base commit"],
    );
    let base = git_stdout(&rig.project_root, home.path(), &["rev-parse", "HEAD"]);
    git_ok(
        &rig.project_root,
        home.path(),
        &["update-ref", "refs/remotes/origin/main", &base],
    );
    std::fs::write(rig.project_root.join("README.md"), "next\n").expect("write next file");
    git_ok(&rig.project_root, home.path(), &["add", "-A"]);
    git_ok(
        &rig.project_root,
        home.path(),
        &["commit", "-q", "-m", "second change"],
    );

    let preview = push_get_on(&rig.state, &rig.workspace_id).await;
    assert_eq!(
        preview.status,
        StatusCode::OK,
        "push preview body: {}",
        String::from_utf8_lossy(&preview.bytes)
    );
    assert_eq!(preview.json["branch"], json!("main"));
    assert_eq!(preview.json["ahead"], json!(1));
    assert_eq!(preview.json["has_more"], json!(false));
    assert_eq!(
        preview.json["commits"][0]["subject"],
        json!("second change")
    );
    assert!(
        preview.json["commits"][0]["committed_at"]
            .as_i64()
            .is_some_and(|millis| millis > 1_000_000_000_000),
        "commit time is reported in milliseconds: {}",
        preview.json["commits"][0]["committed_at"]
    );

    let unknown = push_get_on(&rig.state, "workspace-that-does-not-exist").await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.json["code"].as_str(), Some("not_found"));

    rig.state
        .storage
        .execute_write(&format!(
            "UPDATE proj_workspaces SET status = 'cleaned' WHERE workspace_id = '{}'",
            rig.workspace_id
        ))
        .await
        .expect("mark workspace cleaned");
    let cleaned = push_get_on(&rig.state, &rig.workspace_id).await;
    assert_eq!(cleaned.status, StatusCode::CONFLICT);
    assert_eq!(cleaned.json["code"].as_str(), Some("invalid_state"));
}

// REQ-007 / AC-011: the commit and push commands drive the real orchestrator runtime and Git
// adapter against a temporary repository with a local bare origin, so no network is involved.
struct CommitPushRig {
    _data_dir: TempDir,
    _repo_dir: TempDir,
    runtime: RuntimeHandle,
    project_id: String,
    workspace_id: String,
    workspace_root: PathBuf,
    home: PathBuf,
    bare_origin: PathBuf,
}

async fn new_commit_push_rig() -> CommitPushRig {
    let data_dir = TempDir::new().expect("temp data dir");
    let repo_dir = TempDir::new().expect("temp repo parent");
    let repo_root = repo_dir.path().join("workspace");
    let home = repo_dir.path().join("home");
    let bare_origin = repo_dir.path().join("origin.git");
    std::fs::create_dir_all(&repo_root).expect("create repo root");
    std::fs::create_dir_all(&home).expect("create git home");
    std::fs::create_dir_all(&bare_origin).expect("create bare origin dir");
    git_ok(&repo_root, &home, &["init", "-q", "-b", "main"]);
    git_ok(&repo_root, &home, &["config", "commit.gpgsign", "false"]);
    git_ok(&repo_root, &home, &["config", "user.name", "Braid Test"]);
    git_ok(
        &repo_root,
        &home,
        &["config", "user.email", "test@braid.local"],
    );
    std::fs::write(repo_root.join("README.md"), "base\n").expect("write base file");
    git_ok(&repo_root, &home, &["add", "-A"]);
    git_ok(&repo_root, &home, &["commit", "-q", "-m", "base commit"]);
    git_ok(&bare_origin, &home, &["init", "--bare", "-q", "-b", "main"]);
    let bare_text = bare_origin.to_str().expect("utf8 bare origin").to_owned();
    git_ok(&repo_root, &home, &["remote", "add", "origin", &bare_text]);

    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.path().to_path_buf(),
        ..StorageConfig::default()
    })
    .await
    .expect("storage opens");
    let blobs = BlobStore::new(data_dir.path().join("blobs"));
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![Arc::new(
        MockProvider::new("codex", Default::default()),
    )]));
    let ports = RuntimePorts {
        git: Arc::new(GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: data_dir.path().join("worktrees"),
            previous_worktrees_roots: Vec::new(),
        })),
        ..RuntimePorts::default()
    };
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        providers,
        blobs,
        RuntimeConfig {
            trust_store_path: data_dir.path().join("trusted_actions.json"),
            ..RuntimeConfig::default()
        },
        ports,
    )
    .await
    .expect("runtime spawns");
    let project = storage
        .create_project(
            "Commit Push Rig",
            repo_root.to_str().expect("utf8 root"),
            "main",
        )
        .await
        .expect("project created");
    let (_, workspace_id) =
        create_thread(&storage, &runtime, &project.project_id, "main-thread").await;
    let workspace = storage
        .get_workspace(&workspace_id)
        .await
        .expect("read workspace")
        .expect("workspace exists");
    assert_eq!(
        workspace.kind,
        WorkspaceKind::Main,
        "the main thread must live in the main workspace"
    );
    assert_eq!(workspace.status, WorkspaceStatus::Active);
    let workspace_root =
        std::fs::canonicalize(&workspace.worktree_path).expect("canonical workspace root");
    CommitPushRig {
        _data_dir: data_dir,
        _repo_dir: repo_dir,
        runtime,
        project_id: project.project_id,
        workspace_id,
        workspace_root,
        home,
        bare_origin,
    }
}

#[tokio::test]
async fn workspace_commit_and_push_commands_run_through_the_runtime() {
    let rig = new_commit_push_rig().await;
    std::fs::write(rig.workspace_root.join("README.md"), "changed\n").expect("modify tracked file");
    std::fs::write(rig.workspace_root.join("new.txt"), "untracked\n")
        .expect("write untracked file");
    let head_before = git_stdout(&rig.workspace_root, &rig.home, &["rev-parse", "HEAD"]);

    let rejected = rig
        .runtime
        .submit(CommandEnvelope {
            command_id: format!("commit-empty-{}", now_ms()),
            command: Command::WorkspaceCommit {
                project_id: rig.project_id.clone(),
                workspace_id: rig.workspace_id.clone(),
                message: "   ".to_owned(),
            },
        })
        .await
        .expect("runtime responds");
    assert_eq!(rejected.status, CommandStatus::Rejected);
    assert_eq!(
        rejected
            .error
            .expect("a rejection carries an error body")
            .code,
        ErrorCode::ValidationFailed
    );
    assert_eq!(
        git_stdout(&rig.workspace_root, &rig.home, &["rev-parse", "HEAD"]),
        head_before,
        "an empty message must not move HEAD"
    );

    let message = "test: commit via runtime";
    let committed = rig
        .runtime
        .submit(CommandEnvelope {
            command_id: format!("commit-valid-{}", now_ms()),
            command: Command::WorkspaceCommit {
                project_id: rig.project_id.clone(),
                workspace_id: rig.workspace_id.clone(),
                message: message.to_owned(),
            },
        })
        .await
        .expect("runtime responds");
    assert_eq!(committed.status, CommandStatus::Accepted, "{committed:?}");
    let result: WorkspaceCommitResult =
        serde_json::from_value(committed.data).expect("commit result DTO");
    assert_eq!(result.workspace.workspace_id, rig.workspace_id);
    let head_after = git_stdout(&rig.workspace_root, &rig.home, &["rev-parse", "HEAD"]);
    assert_eq!(result.commit_sha, head_after);
    assert_ne!(head_after, head_before);
    assert_eq!(
        git_stdout(
            &rig.workspace_root,
            &rig.home,
            &["log", "-1", "--format=%s"]
        ),
        message
    );
    assert!(
        git_stdout(&rig.workspace_root, &rig.home, &["status", "--porcelain"]).is_empty(),
        "the commit must stage tracked and untracked changes"
    );

    let pushed = rig
        .runtime
        .submit(CommandEnvelope {
            command_id: format!("push-{}", now_ms()),
            command: Command::WorkspacePush {
                project_id: rig.project_id.clone(),
                workspace_id: rig.workspace_id.clone(),
            },
        })
        .await
        .expect("runtime responds");
    assert_eq!(pushed.status, CommandStatus::Accepted, "{pushed:?}");
    let result: WorkspacePushResult = serde_json::from_value(pushed.data).expect("push result DTO");
    assert_eq!(result.workspace.workspace_id, rig.workspace_id);
    assert_eq!(result.branch, "main");
    assert_eq!(
        git_stdout(
            &rig.bare_origin,
            &rig.home,
            &["rev-parse", "refs/heads/main"]
        ),
        head_after,
        "the local bare origin received the pushed branch"
    );
    assert_eq!(
        git_stdout(
            &rig.workspace_root,
            &rig.home,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ],
        ),
        "origin/main"
    );
    rig.runtime.shutdown().await;
}

struct SearchResponse {
    status: StatusCode,
    json: Value,
    bytes: Vec<u8>,
}

async fn search_get_on(
    state: &Arc<ServerState>,
    route: &str,
    id: &str,
    q: &str,
    limit: Option<u64>,
) -> SearchResponse {
    let mut uri = format!("/api/{route}/{id}/files/search?q={}", query_value(q));
    if let Some(limit) = limit {
        uri.push_str(&format!("&limit={limit}"));
    }
    let mut request = Request::builder()
        .method("GET")
        .uri(&uri)
        .body(Body::empty())
        .expect("search request");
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
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("search body")
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    SearchResponse {
        status,
        json,
        bytes,
    }
}

fn search_paths(response: &SearchResponse) -> Vec<String> {
    response.json["entries"]
        .as_array()
        .expect("entries array")
        .iter()
        .map(|entry| entry["path"].as_str().expect("entry path").to_owned())
        .collect()
}

fn both_search_targets(rig: &Rig) -> [(&'static str, &str); 2] {
    [
        ("workspaces", rig.workspace_id.as_str()),
        ("projects", rig.project_id.as_str()),
    ]
}

#[tokio::test]
async fn file_search_returns_empty_entries_for_a_blank_query() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "README.md", b"readme\n");

    for (route, id) in both_search_targets(&rig) {
        let response = search_get_on(&rig.state, route, id, "", None).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{route}: blank search must succeed: {}",
            String::from_utf8_lossy(&response.bytes)
        );
        assert_eq!(response.json["entries"], json!([]));
        assert_eq!(response.json["truncated"], json!(false));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn file_search_ranks_filename_matches_and_returns_regular_files_only() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "README.md", b"root readme\n");
    write_file(
        &rig.workspace_root,
        "notes/READMETAIL.txt",
        b"notes readme\n",
    );
    write_file(
        &rig.workspace_root,
        "docs/readme-notes/guide.txt",
        b"path only\n",
    );
    std::fs::create_dir_all(rig.workspace_root.join("readme-dir")).expect("directory fixture");
    let outside = rig._outer_dir.path().join("readme-outside.txt");
    std::fs::write(&outside, b"SYMLINK_SECRET_DO_NOT_LEAK").expect("outside fixture");
    std::os::unix::fs::symlink(outside, rig.workspace_root.join("readme-link.txt"))
        .expect("escaping symlink");

    for (route, id) in both_search_targets(&rig) {
        let response = search_get_on(&rig.state, route, id, "rEaDmE", None).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{route}: {}",
            String::from_utf8_lossy(&response.bytes)
        );
        let paths = search_paths(&response);
        assert_eq!(paths.len(), 3, "{route}: unexpected entries {paths:?}");
        let filename_matches: Vec<&str> = paths[..2].iter().map(String::as_str).collect();
        assert!(
            filename_matches.contains(&"README.md")
                && filename_matches.contains(&"notes/READMETAIL.txt"),
            "{route}: filename matches must rank first: {paths:?}"
        );
        assert_eq!(
            paths[2], "docs/readme-notes/guide.txt",
            "{route}: path-only matches follow filename matches"
        );
        assert!(
            !response
                .bytes
                .windows(b"SYMLINK_SECRET_DO_NOT_LEAK".len())
                .any(|part| part == b"SYMLINK_SECRET_DO_NOT_LEAK"),
            "{route}: an escaping symlink must never be returned"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn file_search_skips_ignored_directories_and_escaping_symlinks() {
    let rig = new_rig().await;
    for dir in [".git", "node_modules", "target", "dist", ".venv"] {
        write_file(
            &rig.workspace_root,
            &format!("{dir}/readme-in-{dir}.txt"),
            b"must be skipped\n",
        );
    }
    let outside = rig._outer_dir.path().join("readme-escape-target.txt");
    std::fs::write(&outside, b"SYMLINK_SECRET_DO_NOT_LEAK").expect("outside fixture");
    std::os::unix::fs::symlink(outside, rig.workspace_root.join("readme-escape.txt"))
        .expect("escaping symlink");

    for (route, id) in both_search_targets(&rig) {
        let response = search_get_on(&rig.state, route, id, "readme", None).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{route}: {}",
            String::from_utf8_lossy(&response.bytes)
        );
        assert_eq!(response.json["entries"], json!([]), "{route}");
        assert_eq!(response.json["truncated"], json!(false), "{route}");
        assert!(
            !response
                .bytes
                .windows(b"SYMLINK_SECRET_DO_NOT_LEAK".len())
                .any(|part| part == b"SYMLINK_SECRET_DO_NOT_LEAK"),
            "{route}: an escaping symlink must never be returned"
        );
    }
}

#[tokio::test]
async fn file_search_clamps_limits_and_reports_truncation() {
    let rig = new_rig().await;
    for index in 0..205 {
        write_file(&rig.workspace_root, &format!("match-{index:02}.txt"), b"x");
    }

    for (route, id) in both_search_targets(&rig) {
        let default = search_get_on(&rig.state, route, id, "match", None).await;
        assert_eq!(default.status, StatusCode::OK, "{route}");
        assert_eq!(search_paths(&default).len(), 50, "{route}: default limit");
        assert_eq!(default.json["truncated"], json!(true), "{route}");

        let zero = search_get_on(&rig.state, route, id, "match", Some(0)).await;
        assert_eq!(zero.status, StatusCode::OK, "{route}");
        assert_eq!(search_paths(&zero).len(), 1, "{route}: lower clamp");
        assert_eq!(zero.json["truncated"], json!(true), "{route}");

        let small = search_get_on(&rig.state, route, id, "match", Some(3)).await;
        assert_eq!(search_paths(&small).len(), 3, "{route}: explicit limit");
        assert_eq!(small.json["truncated"], json!(true), "{route}");

        let huge = search_get_on(&rig.state, route, id, "match", Some(999)).await;
        assert_eq!(search_paths(&huge).len(), 200, "{route}: upper clamp");
        assert_eq!(huge.json["truncated"], json!(true), "{route}: upper clamp");
    }
}

async fn agent_extensions_get(
    state: &Arc<ServerState>,
    project_id: &str,
    provider: &str,
) -> FileResponse {
    let uri = format!(
        "/api/projects/{project_id}/agent-extensions?provider={}",
        query_value(provider)
    );
    let mut request = Request::builder()
        .method("GET")
        .uri(&uri)
        .body(Body::empty())
        .expect("agent extensions request");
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
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("agent extensions body")
        .to_vec();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    FileResponse {
        status,
        headers,
        bytes,
        json,
    }
}

#[tokio::test]
async fn agent_extensions_route_lists_project_scope_and_degrades_unsupported_providers() {
    let rig = new_rig().await;
    write_file(
        &rig.project_root,
        ".claude/skills/braid-only/SKILL.md",
        b"---\nname: braid-only\ndescription: Project skill for the route test.\n---\n",
    );

    let listed = agent_extensions_get(&rig.state, &rig.project_id, "claude").await;
    assert_eq!(listed.status, StatusCode::OK);
    let supported = listed.json["supported"].as_bool().unwrap_or(false);
    assert!(supported, "claude must be a supported provider");
    let entry = listed.json["extensions"]
        .as_array()
        .expect("extensions array")
        .iter()
        .find(|entry| entry["name"] == json!("braid-only"))
        .expect("project skill is listed")
        .clone();
    assert_eq!(entry["kind"], json!("skill"));
    assert_eq!(entry["source"], json!("project"));
    assert_eq!(entry["invocation"], json!("/braid-only"));
    assert_eq!(
        entry["description"],
        json!("Project skill for the route test.")
    );

    let sdk = agent_extensions_get(&rig.state, &rig.project_id, "claude_sdk").await;
    assert_eq!(sdk.status, StatusCode::OK);
    assert_eq!(sdk.json["supported"], json!(true));
    let sdk_entry = sdk.json["extensions"]
        .as_array()
        .expect("extensions array")
        .iter()
        .find(|entry| entry["name"] == json!("braid-only"))
        .expect("project skill is listed for claude_sdk")
        .clone();
    assert_eq!(sdk_entry["kind"], json!("skill"));
    assert_eq!(sdk_entry["invocation"], json!("/braid-only"));

    let unsupported = agent_extensions_get(&rig.state, &rig.project_id, "acp:custom").await;
    assert_eq!(unsupported.status, StatusCode::OK);
    assert_eq!(unsupported.json["supported"], json!(false));
    assert_eq!(unsupported.json["extensions"], json!([]));

    let missing = agent_extensions_get(&rig.state, "missing-project", "claude").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn agent_extensions_route_merges_protocol_commands_and_overrides_disk_duplicates() {
    let provider: Arc<dyn ProviderAdapter> = Arc::new(ProtocolExtensionProvider {
        inner: MockProvider::new("claude", Default::default()),
        extensions: vec![
            AgentExtensionEntry {
                kind: AgentExtensionKind::Command,
                name: "deploy".to_owned(),
                description: "Protocol deploy.".to_owned(),
                source: AgentExtensionSource::Unknown,
                invocation: "/deploy".to_owned(),
            },
            AgentExtensionEntry {
                kind: AgentExtensionKind::Command,
                name: "explain".to_owned(),
                description: "Explain the code.".to_owned(),
                source: AgentExtensionSource::Unknown,
                invocation: "/explain".to_owned(),
            },
        ],
    });
    let acp_provider: Arc<dyn ProviderAdapter> = Arc::new(ProtocolExtensionProvider {
        inner: MockProvider::new("acp:custom", Default::default()),
        extensions: vec![AgentExtensionEntry {
            kind: AgentExtensionKind::Command,
            name: "custom".to_owned(),
            description: "Custom ACP command.".to_owned(),
            source: AgentExtensionSource::Unknown,
            invocation: "/custom".to_owned(),
        }],
    });
    let rig = new_rig_with_providers(vec![provider, acp_provider]).await;
    write_file(
        &rig.project_root,
        ".claude/skills/braid-only/SKILL.md",
        b"---\nname: braid-only\ndescription: Project skill.\n---\n",
    );
    write_file(
        &rig.project_root,
        ".claude/commands/deploy.md",
        b"---\ndescription: Disk deploy.\n---\n",
    );

    let listed = agent_extensions_get(&rig.state, &rig.project_id, "claude").await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.json["supported"], json!(true));
    let extensions = listed.json["extensions"]
        .as_array()
        .expect("extensions array");

    let deploys: Vec<Value> = extensions
        .iter()
        .filter(|entry| entry["name"] == json!("deploy"))
        .cloned()
        .collect();
    assert_eq!(
        deploys.len(),
        1,
        "protocol command overrides disk duplicate"
    );
    assert_eq!(deploys[0]["kind"], json!("command"));
    assert_eq!(deploys[0]["description"], json!("Protocol deploy."));
    assert_eq!(deploys[0]["source"], json!("unknown"));
    assert_eq!(deploys[0]["invocation"], json!("/deploy"));

    let explain = extensions
        .iter()
        .position(|entry| entry["name"] == json!("explain"))
        .expect("protocol command is merged");
    let explain = &extensions[explain];
    assert_eq!(explain["kind"], json!("command"));
    assert_eq!(explain["description"], json!("Explain the code."));
    assert_eq!(explain["source"], json!("unknown"));
    assert_eq!(explain["invocation"], json!("/explain"));

    let skill_index = extensions
        .iter()
        .position(|entry| entry["name"] == json!("braid-only"))
        .expect("disk skill remains listed");
    let deploy_index = extensions
        .iter()
        .position(|entry| entry["name"] == json!("deploy"))
        .expect("protocol command present");
    let explain_index = extensions
        .iter()
        .position(|entry| entry["name"] == json!("explain"))
        .expect("protocol command present");
    assert_eq!(extensions[skill_index]["kind"], json!("skill"));
    assert!(skill_index < explain_index, "skills sort before commands");
    assert!(
        deploy_index < explain_index,
        "commands keep disk name ordering"
    );

    let acp = agent_extensions_get(&rig.state, &rig.project_id, "acp:custom").await;
    assert_eq!(acp.status, StatusCode::OK);
    assert_eq!(acp.json["supported"], json!(true));
    assert_eq!(
        acp.json["extensions"],
        json!([{
            "kind": "command",
            "name": "custom",
            "description": "Custom ACP command.",
            "source": "unknown",
            "invocation": "/custom",
        }]),
        "protocol commands make an otherwise unsupported provider supported"
    );
}

/// Oneshot GET against one already-built router so per-router rate-limit buckets accumulate.
async fn router_get(router: &axum::Router, uri: &str) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .expect("get request");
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
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body")
        .to_vec();
    (status, bytes)
}

// WP-7: file search and preview each have their own per-token bucket and answer 429 when hammered.
#[tokio::test]
async fn file_search_and_preview_rate_limit_a_hammering_token() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "README.md", b"readme\n");
    let router = build_router(rig.state.clone());

    let search_uri = format!("/api/workspaces/{}/files/search?q=readme", rig.workspace_id);
    let mut search_limited = false;
    for _ in 0..64 {
        let (status, bytes) = router_get(&router, &search_uri).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            let json: Value = serde_json::from_slice(&bytes).expect("rate limit body");
            assert_eq!(json["code"], json!("rate_limited"));
            search_limited = true;
            break;
        }
        assert_eq!(status, StatusCode::OK);
    }
    assert!(
        search_limited,
        "hammering file search must eventually return 429"
    );

    let preview_uri = format!("/api/workspaces/{}/file?path=README.md", rig.workspace_id);
    let mut preview_limited = false;
    for _ in 0..96 {
        let (status, bytes) = router_get(&router, &preview_uri).await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            let json: Value = serde_json::from_slice(&bytes).expect("rate limit body");
            assert_eq!(json["code"], json!("rate_limited"));
            preview_limited = true;
            break;
        }
        assert_eq!(status, StatusCode::OK);
    }
    assert!(
        preview_limited,
        "hammering file preview must eventually return 429"
    );
}
