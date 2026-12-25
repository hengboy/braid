//! Behavior coverage for the token-scoped loopback preview server and `POST /api/previews`.
//!
//! Every case drives the real Axum router with a Bearer credential and a real temporary
//! workspace/project root, then reaches the lazily started loopback listener over raw HTTP so the
//! served bytes, headers and confinement are observed end to end.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::domain::{
    BackgroundTaskClass, BackgroundTaskKind, BackgroundTaskSource, BackgroundTaskStatus,
    BackgroundTaskWakePolicy, InteractionMode, PermissionMode, ThreadStatus,
};
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus, ThreadCreateParams};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router, serve};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ORIGIN: &str = "http://localhost:5173";

struct Rig {
    _data_dir: TempDir,
    _outer_dir: TempDir,
    state: Arc<ServerState>,
    router: axum::Router,
    project_id: String,
    workspace_id: String,
    thread_id: String,
    workspace_root: PathBuf,
    project_root: PathBuf,
    data_dir: PathBuf,
}

struct ApiResponse {
    status: StatusCode,
    json: Value,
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
                workspace_mode: None,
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
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![Arc::new(
        MockProvider::new("codex", Default::default()),
    )]));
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
    let (thread_id, workspace_id) =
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
        runtime,
        providers,
        identity,
        config,
        collaborators,
    );
    let router = build_router(state.clone());
    Rig {
        _data_dir: data_dir,
        _outer_dir: outer_dir,
        state,
        router,
        project_id: project.project_id,
        workspace_id,
        thread_id,
        workspace_root,
        project_root,
        data_dir: canonical_data,
    }
}

async fn api_request(
    rig: &Rig,
    method: &str,
    path: &str,
    body: Option<Value>,
    bearer: Option<&str>,
) -> ApiResponse {
    let mut builder = Request::builder().method(method).uri(path);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let mut request = builder
        .body(match body {
            Some(body) => Body::from(body.to_string()),
            None => Body::empty(),
        })
        .expect("api request");
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    ApiResponse {
        status: response.status(),
        json: response_json(response).await,
    }
}

async fn response_json(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn post_preview(rig: &Rig, body: Value, bearer: Option<&str>) -> ApiResponse {
    api_request(rig, "POST", "/api/previews", Some(body), bearer).await
}

async fn get_json(rig: &Rig, path: &str) -> ApiResponse {
    api_request(rig, "GET", path, None, Some(TOKEN)).await
}

struct RawResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

async fn raw_get(port: u16, target: &str) -> RawResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect preview listener");
    let request =
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response head separator");
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .expect("status code");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    RawResponse {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

fn encode_absolute_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

#[tokio::test]
async fn previews_require_auth_and_reject_invalid_requests() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "notes.txt", b"not a markup preview\n");
    let secret = b"TRAVERSAL_SECRET_DO_NOT_LEAK";
    std::fs::write(rig._outer_dir.path().join("secret.html"), secret).expect("outside fixture");
    let data_secret = b"DATA_DIR_SECRET_DO_NOT_LEAK";
    let data_file = write_file(&rig.data_dir, "secret.html", data_secret);

    let unauth = post_preview(
        &rig,
        json!({ "workspace_id": rig.workspace_id, "path": "notes.txt" }),
        None,
    )
    .await;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    let non_preview = post_preview(
        &rig,
        json!({ "workspace_id": rig.workspace_id, "path": "notes.txt" }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        non_preview.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        non_preview.json
    );

    let no_target = post_preview(&rig, json!({ "path": "index.html" }), Some(TOKEN)).await;
    assert_eq!(no_target.status, StatusCode::BAD_REQUEST);

    let traversal = post_preview(
        &rig,
        json!({ "workspace_id": rig.workspace_id, "path": "../secret.html" }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        traversal.status,
        StatusCode::FORBIDDEN,
        "{:?}",
        traversal.json
    );

    let escaped_data = post_preview(
        &rig,
        json!({
            "workspace_id": rig.workspace_id,
            "path": data_file.to_string_lossy(),
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        escaped_data.status,
        StatusCode::FORBIDDEN,
        "{:?}",
        escaped_data.json
    );
    let body = escaped_data.json.to_string();
    assert!(!body.contains("DATA_DIR_SECRET_DO_NOT_LEAK"));
}

#[tokio::test]
async fn open_preview_serves_entry_assets_and_confines_requests() {
    let rig = new_rig().await;
    let index =
        b"<!doctype html><link rel=\"stylesheet\" href=\"assets/styles.css\"><h1>Hello</h1>";
    let css = b"body { color: red; }\n";
    write_file(&rig.workspace_root, "index.html", index);
    write_file(&rig.workspace_root, "assets/styles.css", css);
    write_file(&rig.workspace_root, "docs/index.html", b"<h1>Docs</h1>");
    let secret = b"SECRET_OUTSIDE_ROOT";
    std::fs::write(rig._outer_dir.path().join("secret.html"), secret).expect("outside fixture");
    let data_secret = b"DATA_DIR_SECRET";
    let data_file = write_file(&rig.data_dir, "secret.html", data_secret);

    let seeded = api_request(
        &rig,
        "POST",
        "/api/browser/spaces",
        Some(json!({
            "project_id": rig.project_id,
            "name": "Browser",
            "display_mode": "headless",
            "policy": {
                "allowed_localhost_ports": [3000],
                "trusted_dev_origins": ["http://localhost:3000"],
                "blocked_origins": ["https://blocked.example"]
            }
        })),
        Some(TOKEN),
    )
    .await;
    assert_eq!(seeded.status, StatusCode::OK, "{:?}", seeded.json);

    let opened = post_preview(
        &rig,
        json!({ "workspace_id": rig.workspace_id, "path": "index.html" }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{:?}", opened.json);
    let url = opened.json["url"].as_str().expect("url").to_owned();
    let origin = opened.json["origin"].as_str().expect("origin").to_owned();
    let port = opened.json["port"].as_u64().expect("port") as u16;
    assert_eq!(origin, format!("http://127.0.0.1:{port}"));
    assert!(url.starts_with(&format!("{origin}/preview/")), "{url}");
    let path = url.strip_prefix(&origin).expect("path under origin");
    let token = path
        .strip_prefix("/preview/")
        .and_then(|rest| rest.split('/').next())
        .expect("token segment");
    assert_eq!(token.len(), 64, "token is 32 random bytes as hex");

    let entry = raw_get(port, path).await;
    assert_eq!(entry.status, 200);
    assert_eq!(entry.header("content-type"), Some("text/html"));
    assert_eq!(entry.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(entry.header("cache-control"), Some("no-store"));
    assert_eq!(entry.header("referrer-policy"), Some("no-referrer"));
    assert!(
        entry.header("content-security-policy").is_none(),
        "preview must not sandbox scripts or block relative assets"
    );
    assert_eq!(entry.body, index);

    let asset = raw_get(port, &format!("/preview/{token}/assets/styles.css")).await;
    assert_eq!(asset.status, 200);
    assert_eq!(asset.header("content-type"), Some("text/css"));
    assert_eq!(asset.body, css);

    let directory_index = raw_get(port, &format!("/preview/{token}/docs")).await;
    assert_eq!(directory_index.status, 200);
    assert_eq!(directory_index.header("content-type"), Some("text/html"));
    assert_eq!(directory_index.body, b"<h1>Docs</h1>");

    let unknown = raw_get(port, &format!("/preview/{}/index.html", "0".repeat(64))).await;
    assert_eq!(unknown.status, 404);

    let escape = raw_get(port, &format!("/preview/{token}/%2e%2e/secret.html")).await;
    assert!(
        escape.status == 403 || escape.status == 404,
        "unexpected status {}",
        escape.status
    );
    assert!(!contains(&escape.body, secret));

    let data_escape = raw_get(
        port,
        &format!("/preview/{token}/{}", encode_absolute_path(&data_file)),
    )
    .await;
    assert!(
        data_escape.status == 403 || data_escape.status == 404,
        "unexpected status {}",
        data_escape.status
    );
    assert!(!contains(&data_escape.body, data_secret));

    let spaces = get_json(
        &rig,
        &format!("/api/browser/spaces?project_id={}", rig.project_id),
    )
    .await;
    assert_eq!(spaces.status, StatusCode::OK, "{:?}", spaces.json);
    let updated = spaces.json["spaces"]
        .as_array()
        .expect("spaces array")
        .iter()
        .find(|candidate| candidate["project_id"] == json!(rig.project_id))
        .expect("project space");
    // Preview no longer mutates the project space policy: the capability
    // URL is served by its own token-scoped listener and browser policy
    // restrictions were removed, so the seeded compatibility fields stay put.
    let ports = updated["policy"]["allowed_localhost_ports"]
        .as_array()
        .expect("ports");
    assert_eq!(ports, &vec![json!(3000)]);
    let origins = updated["policy"]["trusted_dev_origins"]
        .as_array()
        .expect("origins");
    assert_eq!(origins, &vec![json!("http://localhost:3000")]);
    let blocked = updated["policy"]["blocked_origins"]
        .as_array()
        .expect("blocked");
    assert!(blocked.contains(&json!("https://blocked.example")));
}

#[tokio::test]
async fn open_preview_works_for_project_files() {
    let rig = new_rig().await;
    let html = b"<html><body>project preview</body></html>";
    write_file(&rig.project_root, "site.HTML", html);

    let opened = post_preview(
        &rig,
        json!({ "project_id": rig.project_id, "path": "site.HTML" }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{:?}", opened.json);
    let url = opened.json["url"].as_str().expect("url");
    let origin = opened.json["origin"].as_str().expect("origin");
    let port = opened.json["port"].as_u64().expect("port") as u16;
    let path = url.strip_prefix(origin).expect("path under origin");
    let served = raw_get(port, path).await;
    assert_eq!(served.status, 200);
    assert_eq!(served.header("content-type"), Some("text/html"));
    assert_eq!(served.body, html);
    let tasks = rig
        .state
        .storage
        .list_background_tasks_by_thread(&rig.thread_id)
        .await
        .expect("tasks");
    assert!(
        tasks.is_empty(),
        "a project preview without a thread must not create a task"
    );
}

#[tokio::test]
async fn open_preview_url_survives_spaces_and_shutdown_stops_listener() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "my page.html", b"<h1>Spaced</h1>");

    let handle = serve(rig.state.clone()).await.expect("host serves");
    let opened = post_preview(
        &rig,
        json!({ "workspace_id": rig.workspace_id, "path": "my page.html" }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{:?}", opened.json);
    let url = opened.json["url"].as_str().expect("url").to_owned();
    let origin = opened.json["origin"].as_str().expect("origin").to_owned();
    let port = opened.json["port"].as_u64().expect("port") as u16;
    assert!(url.contains("my%20page.html"), "{url}");
    let path = url.strip_prefix(&origin).expect("path under origin");
    let served = raw_get(port, path).await;
    assert_eq!(served.status, 200);
    assert_eq!(served.body, b"<h1>Spaced</h1>");

    handle.shutdown().await;
    let mut closed = false;
    for _ in 0..20 {
        match TcpStream::connect(("127.0.0.1", port)).await {
            Err(_) => {
                closed = true;
                break;
            }
            Ok(_) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    assert!(closed, "preview listener must stop on host shutdown");
}

#[tokio::test]
async fn threaded_preview_rejects_missing_or_mismatched_threads() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "index.html", b"<h1>Threaded</h1>");

    let missing = post_preview(
        &rig,
        json!({
            "workspace_id": rig.workspace_id,
            "thread_id": "missing-thread",
            "path": "index.html",
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{:?}", missing.json);

    let other_repo = rig._outer_dir.path().join("other-repo");
    std::fs::create_dir_all(&other_repo).expect("other repo root");
    let other_project = rig
        .state
        .storage
        .create_project("Other", other_repo.to_str().expect("utf8"), "main")
        .await
        .expect("other project");
    let (other_project_thread, _) = create_thread(
        &rig.state.storage,
        &rig.state.runtime,
        &other_project.project_id,
        "other-project-thread",
    )
    .await;
    let cross_project = post_preview(
        &rig,
        json!({
            "workspace_id": rig.workspace_id,
            "thread_id": other_project_thread,
            "path": "index.html",
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        cross_project.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        cross_project.json
    );
    let cross_project_by_project = post_preview(
        &rig,
        json!({
            "project_id": rig.project_id,
            "thread_id": other_project_thread,
            "path": "index.html",
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        cross_project_by_project.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        cross_project_by_project.json
    );

    let other_workspace_id = format!("other-workspace-{}", now_ms());
    let other_workspace_path = rig.project_root.to_string_lossy().replace('\'', "''");
    rig.state
        .storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, \
              updated_at) VALUES ('{other_workspace_id}', '{}', 'main', 'active', 'main', \
              '{other_workspace_path}', 1, 1)",
            rig.project_id
        ))
        .await
        .expect("second workspace row");
    rig.state
        .storage
        .execute_write(&format!(
            "UPDATE proj_threads SET workspace_id = '{other_workspace_id}' \
             WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("move thread to second workspace");
    let cross_workspace = post_preview(
        &rig,
        json!({
            "workspace_id": rig.workspace_id,
            "thread_id": rig.thread_id,
            "path": "index.html",
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(
        cross_workspace.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        cross_workspace.json
    );

    assert!(
        rig.state
            .storage
            .list_background_tasks_by_thread(&rig.thread_id)
            .await
            .expect("tasks")
            .is_empty(),
        "rejected threading requests must not create host service tasks"
    );
}

#[tokio::test]
async fn threaded_preview_registers_host_service_task() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "docs/page.html", b"<h1>Threaded</h1>");

    let opened = post_preview(
        &rig,
        json!({
            "workspace_id": rig.workspace_id,
            "thread_id": rig.thread_id,
            "path": "docs/page.html",
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{:?}", opened.json);
    let url = opened.json["url"].as_str().expect("url");
    let origin = opened.json["origin"].as_str().expect("origin");
    let port = opened.json["port"].as_u64().expect("port") as u16;
    let path = url
        .strip_prefix(origin)
        .expect("path under origin")
        .to_owned();
    let token = path
        .strip_prefix("/preview/")
        .and_then(|rest| rest.split('/').next())
        .expect("token segment")
        .to_owned();
    let served = raw_get(port, &path).await;
    assert_eq!(served.status, 200);
    assert_eq!(served.body, b"<h1>Threaded</h1>");

    let tasks = rig
        .state
        .storage
        .list_background_tasks_by_thread(&rig.thread_id)
        .await
        .expect("tasks");
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.thread_id, rig.thread_id);
    assert_eq!(task.turn_id, format!("host-service:{}", task.task_id));
    assert_eq!(task.turn_ordinal, None);
    assert_eq!(task.kind, BackgroundTaskKind::LocalService);
    assert_eq!(task.source, BackgroundTaskSource::HostService);
    assert_eq!(task.class, BackgroundTaskClass::HostService);
    assert_eq!(task.wake_policy, BackgroundTaskWakePolicy::Never);
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert_eq!(task.title, "page.html");
    assert_eq!(task.badge.as_deref(), Some("Host preview"));
    assert_eq!(task.command, None);
    assert_eq!(task.cwd, None);
    assert_eq!(task.output_preview, None);
    assert_eq!(task.output_blob_sha256, None);
    assert!(!task.output_truncated);
    assert_eq!(task.exit_code, None);
    assert!(!task.returned_to_session);
    assert!(!task.can_cancel);
    assert_eq!(task.service_url.as_deref(), Some(origin));
    assert!(
        !task
            .service_url
            .as_deref()
            .expect("service url")
            .contains("/preview/"),
        "service_url must be the origin only"
    );
    assert!(
        !task
            .service_url
            .as_deref()
            .expect("service url")
            .contains(&token)
    );
    assert!(task.service_ready);
    assert!(task.finished_at.is_none());

    let thread = rig
        .state
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(thread.queued_count, 0);
}

#[tokio::test]
async fn host_preview_task_finishes_idempotently_and_cancels_on_shutdown() {
    let rig = new_rig().await;
    write_file(&rig.workspace_root, "index.html", b"<h1>One</h1>");
    write_file(&rig.workspace_root, "two.html", b"<h1>Two</h1>");

    let opened = post_preview(
        &rig,
        json!({
            "workspace_id": rig.workspace_id,
            "thread_id": rig.thread_id,
            "path": "index.html",
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{:?}", opened.json);
    let first_task = rig
        .state
        .storage
        .list_background_tasks_by_thread(&rig.thread_id)
        .await
        .expect("tasks")
        .into_iter()
        .next()
        .expect("first task");

    let error = rig
        .state
        .runtime
        .finish_host_service_task(first_task.task_id.clone(), BackgroundTaskStatus::Running)
        .await
        .expect_err("Running is not terminal");
    assert!(matches!(error, CoreError::InvalidState(_)), "{error}");

    let finished = rig
        .state
        .runtime
        .finish_host_service_task(first_task.task_id.clone(), BackgroundTaskStatus::Completed)
        .await
        .expect("finish completed")
        .expect("running task is returned");
    assert_eq!(finished.status, BackgroundTaskStatus::Completed);
    assert!(finished.finished_at.is_some());
    let again = rig
        .state
        .runtime
        .finish_host_service_task(first_task.task_id.clone(), BackgroundTaskStatus::Completed)
        .await
        .expect("finish is idempotent");
    assert!(again.is_none());

    let handle = serve(rig.state.clone()).await.expect("host serves");
    let second = post_preview(
        &rig,
        json!({
            "workspace_id": rig.workspace_id,
            "thread_id": rig.thread_id,
            "path": "two.html",
        }),
        Some(TOKEN),
    )
    .await;
    assert_eq!(second.status, StatusCode::OK, "{:?}", second.json);
    let second_task = rig
        .state
        .storage
        .list_background_tasks_by_thread(&rig.thread_id)
        .await
        .expect("tasks")
        .into_iter()
        .find(|task| task.task_id != first_task.task_id)
        .expect("second task");
    assert_eq!(second_task.status, BackgroundTaskStatus::Running);

    handle.shutdown().await;
    let cancelled = rig
        .state
        .storage
        .get_background_task(&second_task.task_id)
        .await
        .expect("task lookup")
        .expect("task exists");
    assert_eq!(cancelled.status, BackgroundTaskStatus::Cancelled);
    assert!(cancelled.finished_at.is_some());
    let still_completed = rig
        .state
        .storage
        .get_background_task(&first_task.task_id)
        .await
        .expect("task lookup")
        .expect("task exists");
    assert_eq!(still_completed.status, BackgroundTaskStatus::Completed);
}
