//! Behavior coverage for the server's federation registry, directory browsing and redacted
//! diagnostics export. Traceability: REQ-001/AC-001, REQ-003/AC-007, REQ-009/AC-018.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, Response, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::host_registry::{HostRegistry, NewRemoteHost};
use braid_core::now_ms;
use braid_core::ports::{
    PortError, ProviderRegistry, PullRequestPort, PullRequestSyncRequest, SecretError, SecretStore,
};
use braid_core::proxy::{ProxyRuntime, SystemProxy};
use braid_core::runtime::hooks::HookEventKind;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ServerEvent, UserMessage,
};
use braid_protocol::host::HostKind;
use braid_protocol::http::{
    CommitMessageResponse, DiagnosticsBundle, FsListEntryKind, FsListResponse, PullRequestRecord,
    PullRequestState, PullRequestsResponse, RemoteHostCredentialsResponse, RemoteHostSummary,
    RemoteHostsResponse,
};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, EventEnvelope, MessageSubmitParams, ThreadCreateParams,
};
use braid_server::{
    ServerCollaborators, ServerConfig, ServerHandle, ServerState, build_router, serve,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::broadcast;
use tower::ServiceExt;

const MEMORY_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Test-local credential backend: the only place a remote host's plaintext token lives.
#[derive(Default)]
struct MemorySecretStore {
    values: Arc<Mutex<HashMap<String, String>>>,
}

impl MemorySecretStore {
    fn snapshot(&self) -> HashMap<String, String> {
        self.values.lock().expect("secret store lock").clone()
    }

    fn clear(&self) {
        self.values.lock().expect("secret store lock").clear();
    }
}

// The port uses async-trait's boxed-future desugaring; implement that shape directly so this test
// needs no extra dependency beyond the server crate's declared dev-dependencies.
impl SecretStore for MemorySecretStore {
    fn get<'life0, 'life1, 'async_trait>(
        &'life0 self,
        key: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, SecretError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            Ok(self
                .values
                .lock()
                .expect("secret store lock")
                .get(key)
                .cloned())
        })
    }

    fn set<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        key: &'life1 str,
        value: &'life2 str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SecretError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.values
                .lock()
                .expect("secret store lock")
                .insert(key.to_owned(), value.to_owned());
            Ok(())
        })
    }

    fn delete<'life0, 'life1, 'async_trait>(
        &'life0 self,
        key: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = Result<(), SecretError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.values.lock().expect("secret store lock").remove(key);
            Ok(())
        })
    }
}

/// Fixture whose state is assembled through the injected collaborators under test.
struct Rig {
    dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    tokens: TokenService,
    pairing: PairingStore,
    registry: Arc<HostRegistry>,
    secrets: Arc<MemorySecretStore>,
    runtime: RuntimeHandle,
    providers: Arc<dyn ProviderRegistry>,
    identity: HostIdentity,
    data_dir: PathBuf,
    thread_id: String,
}

fn assemble_state(rig: &Rig, host_kind: HostKind, data_dir: PathBuf) -> Arc<ServerState> {
    ServerState::with_collaborators(
        rig.storage.clone(),
        rig.tokens.clone(),
        rig.pairing.clone(),
        BlobStore::new(rig.dir.path().join("blobs")),
        rig.runtime.clone(),
        rig.providers.clone(),
        rig.identity.clone(),
        ServerConfig {
            host_kind,
            ..ServerConfig::loopback()
        },
        ServerCollaborators {
            host_registry: Some(rig.registry.clone()),
            data_dir,
            supports_sdk_bridge: true,
            ..Default::default()
        },
    )
}

async fn create_thread(runtime: &RuntimeHandle, project_id: &str) -> String {
    let response = runtime
        .submit(CommandEnvelope {
            command_id: "fs-diag-thread".to_owned(),
            command: Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: "Diagnostics".to_owned(),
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
        .expect("thread create");
    assert_eq!(response.status, CommandStatus::Accepted);
    response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned()
}

async fn new_rig(host_kind: HostKind, data_dir: Option<PathBuf>) -> Rig {
    let dir = TempDir::new().expect("temp dir");
    let data_dir = data_dir.unwrap_or_else(|| dir.path().to_path_buf());
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().join("db"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage should open");
    let tokens = TokenService::with_memory_token(storage.clone(), MEMORY_TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let identity = HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    provider.queue_turn(MockTurnScript::default());
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime should spawn");
    let project_id = storage
        .create_project("Demo", dir.path().to_str().expect("path"), "main")
        .await
        .expect("project should be created")
        .project_id;
    let thread_id = create_thread(&runtime, &project_id).await;
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = Arc::new(HostRegistry::new(storage.clone(), secrets.clone()));
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens.clone(),
        pairing.clone(),
        BlobStore::new(dir.path().join("blobs")),
        runtime.clone(),
        providers.clone(),
        identity.clone(),
        ServerConfig {
            host_kind,
            ..ServerConfig::loopback()
        },
        ServerCollaborators {
            host_registry: Some(registry.clone()),
            pairing_redemption_timeout: Duration::from_millis(100),
            data_dir: data_dir.clone(),
            supports_sdk_bridge: true,
            ..Default::default()
        },
    );

    Rig {
        dir,
        state,
        storage,
        tokens,
        pairing,
        registry,
        secrets,
        runtime,
        providers,
        identity,
        data_dir,
        thread_id,
    }
}

/// Hidden-space rig confined to a temp tree: the home path is already a normal project, so the
/// hidden root can only be a scratch directory created inside this same temp tree.
async fn new_no_project_rig() -> Rig {
    let dir = TempDir::new().expect("temp dir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("home directory");
    let data_dir = dir.path().to_path_buf();
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().join("db"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage should open");
    storage
        .create_project("Home", home.to_str().expect("utf8 home"), "main")
        .await
        .expect("normal project at home");
    let tokens = TokenService::with_memory_token(storage.clone(), MEMORY_TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let identity = HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime should spawn");
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = Arc::new(HostRegistry::new(storage.clone(), secrets.clone()));
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens.clone(),
        pairing.clone(),
        BlobStore::new(dir.path().join("blobs")),
        runtime.clone(),
        providers.clone(),
        identity.clone(),
        ServerConfig {
            host_kind: HostKind::LocalEmbedded,
            ..ServerConfig::loopback()
        },
        ServerCollaborators {
            host_registry: Some(registry.clone()),
            data_dir: data_dir.clone(),
            supports_sdk_bridge: true,
            ..Default::default()
        },
    );
    Rig {
        dir,
        state,
        storage,
        tokens,
        pairing,
        registry,
        secrets,
        runtime,
        providers,
        identity,
        data_dir,
        thread_id: String::new(),
    }
}

fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .expect("request")
}

fn json_request(method: &str, path: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("json request")
}

fn with_bearer(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).expect("bearer header"),
    );
    req
}

/// Oneshot HTTP with a fixed peer so local requests stay deterministic.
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

async fn body_json(response: Response<Body>) -> Value {
    serde_json::from_slice(
        &to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body"),
    )
    .expect("json response")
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

async fn submit_message(runtime: &RuntimeHandle, thread_id: &str, text: &str) {
    let response = runtime
        .submit(CommandEnvelope {
            command_id: format!("diag-msg-{thread_id}-{text}"),
            command: Command::MessageSubmit(MessageSubmitParams {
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
        })
        .await
        .expect("message submit");
    assert_eq!(response.status, CommandStatus::Accepted);
}

/// Collect the host-list envelopes published after a registry mutation.
async fn host_events(
    rx: &mut broadcast::Receiver<EventEnvelope>,
    wait: Duration,
) -> Vec<Vec<RemoteHostSummary>> {
    let deadline = tokio::time::Instant::now() + wait;
    let mut events = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(envelope)) => {
                if let ServerEvent::RemoteHostsUpdated { hosts } = envelope.event {
                    events.push(hosts);
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) | Err(_) => break,
        }
    }
    events
}

// AC-001: registry CRUD persists metadata in SQLite, keeps tokens in the secret store, never
// echoes them, and publishes exactly one fresh host-list envelope per mutation.
#[tokio::test]
async fn host_registry_crud_keeps_secrets_private_and_broadcasts_host_list() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut rx = r.state.runtime.bus().subscribe_raw();
    let token = "a".repeat(64);

    let empty = http(
        router.clone(),
        with_bearer(request("GET", "/api/hosts"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(empty.status(), StatusCode::OK);
    let empty: RemoteHostsResponse =
        serde_json::from_value(body_json(empty).await).expect("hosts response");
    assert!(empty.hosts.is_empty());

    let created = http(
        router.clone(),
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "Alpha",
                    "base_url": "http://127.0.0.1:9101",
                    "token": token,
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert!(created.status().is_success(), "create should succeed");
    let body = body_json(created).await;
    assert!(
        !body.to_string().contains(&token),
        "token must never be echoed"
    );
    let summary: RemoteHostSummary = serde_json::from_value(body).expect("host summary");
    assert_eq!(summary.display_name, "Alpha");
    assert_eq!(summary.base_url, "http://127.0.0.1:9101");
    assert_eq!(summary.ws_url, "ws://127.0.0.1:9101/ws/rpc");
    assert!(summary.enabled);
    let original_token_id = summary.token_id.clone();

    let rows = r.registry.list().await.expect("registry list");
    assert_eq!(rows.len(), 1, "the row must exist in SQLite");
    assert_eq!(rows[0].host_id, summary.host_id);
    assert!(
        r.secrets.snapshot().values().any(|value| value == &token),
        "the plaintext token must live in the injected secret store"
    );
    assert_eq!(
        host_events(&mut rx, Duration::from_millis(400)).await,
        vec![rows.clone()]
    );

    let rotated_token = "e".repeat(64);
    let patched = http(
        router.clone(),
        with_bearer(
            json_request(
                "PATCH",
                &format!("/api/hosts/{}", summary.host_id),
                json!({
                    "display_name": "Alpha 2",
                    "base_url": "http://127.0.0.1:9102",
                    "enabled": false,
                    "token": rotated_token,
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(patched.status(), StatusCode::OK);
    let patched_body = body_json(patched).await;
    assert!(
        !patched_body.to_string().contains(&rotated_token),
        "the rotated token must never be echoed"
    );
    let patched: RemoteHostSummary = serde_json::from_value(patched_body).expect("patched summary");
    assert_eq!(patched.display_name, "Alpha 2");
    assert_eq!(patched.base_url, "http://127.0.0.1:9102");
    assert!(!patched.enabled);
    assert_fresh_uuid_v7(&patched.token_id, &original_token_id);
    let rows = r.registry.list().await.expect("registry list");
    assert_eq!(rows[0].display_name, "Alpha 2");
    assert_eq!(rows[0].token_id, patched.token_id);
    assert_eq!(
        r.secrets
            .snapshot()
            .get(&format!("remote_host:{}", summary.host_id)),
        Some(&rotated_token),
        "the rotated secret must replace the original in the secret store"
    );
    assert_eq!(
        host_events(&mut rx, Duration::from_millis(400)).await,
        vec![rows.clone()],
        "the rotated token_id and metadata must be broadcast"
    );

    let deleted = http(
        router.clone(),
        with_bearer(
            request("DELETE", &format!("/api/hosts/{}", summary.host_id)),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(deleted.status(), StatusCode::OK);
    assert!(r.registry.list().await.expect("registry list").is_empty());
    assert!(r.secrets.snapshot().is_empty());
    assert_eq!(
        host_events(&mut rx, Duration::from_millis(400)).await,
        vec![Vec::new()]
    );
}

// AC-001: credentials respect the enabled flag and secret lifecycle, and survive a restart over
// the same storage and secret store.
#[tokio::test]
async fn host_credentials_respect_state_and_survive_restart() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let first_token = "b".repeat(64);
    let second_token = "c".repeat(64);

    let created = http(
        router.clone(),
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "Manual",
                    "base_url": "http://127.0.0.1:9201",
                    "token": first_token,
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert!(created.status().is_success());
    let summary: RemoteHostSummary =
        serde_json::from_value(body_json(created).await).expect("host summary");
    let path = format!("/api/hosts/{}/credentials", summary.host_id);

    let credentials = http(
        router.clone(),
        with_bearer(request("POST", &path), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(credentials.status(), StatusCode::OK);
    let credentials: RemoteHostCredentialsResponse =
        serde_json::from_value(body_json(credentials).await).expect("credentials");
    assert_eq!(credentials.token, first_token);
    assert_eq!(credentials.ws_url, "ws://127.0.0.1:9201/ws/rpc");

    let disabled = http(
        router.clone(),
        with_bearer(
            json_request(
                "PATCH",
                &format!("/api/hosts/{}", summary.host_id),
                json!({ "enabled": false }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(disabled.status(), StatusCode::OK);
    let refused = http(
        router.clone(),
        with_bearer(request("POST", &path), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(refused).await["code"], json!("invalid_state"));

    let missing = http(
        router.clone(),
        with_bearer(
            request("POST", "/api/hosts/does-not-exist/credentials"),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(missing).await["code"], json!("not_found"));

    let enabled = http(
        router.clone(),
        with_bearer(
            json_request(
                "PATCH",
                &format!("/api/hosts/{}", summary.host_id),
                json!({ "enabled": true }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(enabled.status(), StatusCode::OK);
    r.secrets.clear();
    let cleared = http(
        router.clone(),
        with_bearer(request("POST", &path), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(cleared.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(cleared).await["code"], json!("not_found"));

    let second = http(
        router.clone(),
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "After clear",
                    "base_url": "http://127.0.0.1:9202",
                    "token": second_token,
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert!(second.status().is_success());
    let second: RemoteHostSummary =
        serde_json::from_value(body_json(second).await).expect("second host");
    let second_path = format!("/api/hosts/{}/credentials", second.host_id);

    let restarted = assemble_state(&r, HostKind::LocalEmbedded, r.data_dir.clone());
    let restarted_router = build_router(restarted);
    let after_restart = http(
        restarted_router,
        with_bearer(request("POST", &second_path), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(after_restart.status(), StatusCode::OK);
    let after_restart: RemoteHostCredentialsResponse =
        serde_json::from_value(body_json(after_restart).await).expect("credentials after restart");
    assert_eq!(after_restart.token, second_token);
}

// AC-001: a pairing code is redeemed server-side into a token the remote host accepts, and a
// registration without either credential is rejected without creating a row.
#[tokio::test]
async fn pairing_code_registration_redeems_a_remote_device_token() {
    let local = new_rig(HostKind::LocalEmbedded, None).await;
    let remote = new_rig(HostKind::RemoteHeadless, None).await;
    let handle: ServerHandle = serve(remote.state.clone()).await.expect("serve remote");
    let base_url = format!("http://{}", handle.addr());
    let code = remote.pairing.mint(now_ms()).expect("pairing code");
    let router = build_router(local.state.clone());

    let missing = http(
        router.clone(),
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({ "display_name": "No credential", "base_url": base_url }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(missing).await["code"], json!("validation_failed"));
    assert!(
        local.registry.list().await.expect("list").is_empty(),
        "a rejected registration must not create a row"
    );

    let created = http(
        router.clone(),
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "Paired",
                    "base_url": base_url,
                    "pairing_code": code,
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert!(
        created.status().is_success(),
        "pairing registration should succeed"
    );
    let body = body_json(created).await;
    assert!(
        !body.to_string().contains(&code),
        "pairing code must not be echoed"
    );
    let summary: RemoteHostSummary = serde_json::from_value(body).expect("paired summary");
    assert_eq!(summary.display_name, "Paired");
    assert_eq!(summary.base_url, base_url);
    assert!(summary.enabled);

    let credentials = http(
        router,
        with_bearer(
            request(
                "POST",
                &format!("/api/hosts/{}/credentials", summary.host_id),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(credentials.status(), StatusCode::OK);
    let credentials: RemoteHostCredentialsResponse =
        serde_json::from_value(body_json(credentials).await).expect("credentials");
    assert_eq!(credentials.base_url, base_url);
    assert!(
        remote
            .tokens
            .verify(&credentials.token)
            .await
            .expect("verify")
            .is_some(),
        "the redeemed token must be valid on the remote host"
    );
    handle.shutdown().await;
}

// AC-001: a remote-headless host refuses every registry route with `forbidden` and no mutation.
#[tokio::test]
async fn remote_headless_registry_routes_are_forbidden_without_mutation() {
    let r = new_rig(HostKind::RemoteHeadless, None).await;
    r.registry
        .create(NewRemoteHost {
            display_name: "Seeded".to_owned(),
            base_url: "http://127.0.0.1:9301".to_owned(),
            token: "d".repeat(64),
            token_id: None,
        })
        .await
        .expect("seed host");
    let summary = r.registry.list().await.expect("list").remove(0);
    let secrets_before = r.secrets.snapshot();
    let rows_before = r.registry.list().await.expect("list");
    let router = build_router(r.state.clone());
    let host_id = summary.host_id;

    let cases = vec![
        with_bearer(request("GET", "/api/hosts"), MEMORY_TOKEN),
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "Blocked",
                    "base_url": "http://127.0.0.1:9302",
                    "token": "e".repeat(64),
                }),
            ),
            MEMORY_TOKEN,
        ),
        with_bearer(
            json_request(
                "PATCH",
                &format!("/api/hosts/{host_id}"),
                json!({ "display_name": "Blocked" }),
            ),
            MEMORY_TOKEN,
        ),
        with_bearer(
            request("DELETE", &format!("/api/hosts/{host_id}")),
            MEMORY_TOKEN,
        ),
        with_bearer(
            request("POST", &format!("/api/hosts/{host_id}/credentials")),
            MEMORY_TOKEN,
        ),
    ];
    for (index, case) in cases.into_iter().enumerate() {
        let response = http(router.clone(), case).await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "case {index} must be refused on a remote host"
        );
        assert_eq!(body_json(response).await["code"], json!("forbidden"));
    }
    assert_eq!(r.registry.list().await.expect("list"), rows_before);
    assert_eq!(r.secrets.snapshot(), secrets_before);
}

// AC-007: directory listing enforces auth and path hygiene, lists any absolute directory, reports
// the home directory as its root and answers not_found for a vanished path.
#[tokio::test]
async fn fs_list_enforces_auth_path_hygiene_and_vanished_paths() {
    let root = TempDir::new().expect("project root");
    std::fs::write(root.path().join("alpha.txt"), "alpha").expect("write file");
    std::fs::create_dir(root.path().join("sub")).expect("create subdir");
    std::fs::write(root.path().join("sub/nested.txt"), "nested").expect("write nested file");
    let root_path = std::fs::canonicalize(root.path()).expect("canonical root");
    let sub_path = std::fs::canonicalize(root.path().join("sub")).expect("canonical sub");
    let r = new_rig(HostKind::RemoteHeadless, None).await;
    let router = build_router(r.state.clone());

    assert_eq!(
        http(router.clone(), request("GET", "/api/fs/list"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let home = braid_core::storage::default_home_directory()
        .and_then(|home| std::fs::canonicalize(home).ok())
        .expect("a resolvable home directory");
    let listed = http(
        router.clone(),
        with_bearer(request("GET", "/api/fs/list"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: FsListResponse = serde_json::from_value(body_json(listed).await).expect("fs list");
    assert_eq!(listed.current_path, home.to_string_lossy());
    assert_eq!(
        listed.parent_path,
        home.parent()
            .map(|parent| parent.to_string_lossy().into_owned())
    );
    assert_eq!(listed.roots, vec![home.to_string_lossy().into_owned()]);

    let root_query = format!("/api/fs/list?path={}", encode_path(&root_path));
    let listed = http(
        router.clone(),
        with_bearer(request("GET", &root_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: FsListResponse = serde_json::from_value(body_json(listed).await).expect("fs list");
    assert_eq!(listed.current_path, root_path.to_string_lossy());
    assert_eq!(
        listed.parent_path,
        root_path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
    );
    assert_eq!(listed.roots, vec![home.to_string_lossy().into_owned()]);
    assert!(
        listed
            .entries
            .iter()
            .any(|entry| { entry.name == "alpha.txt" && entry.kind == FsListEntryKind::File })
    );
    assert!(
        listed
            .entries
            .iter()
            .any(|entry| { entry.name == "sub" && entry.kind == FsListEntryKind::Directory })
    );

    let sub_query = format!("/api/fs/list?path={}", encode_path(&sub_path));
    let sub = http(
        router.clone(),
        with_bearer(request("GET", &sub_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(sub.status(), StatusCode::OK);
    let sub: FsListResponse = serde_json::from_value(body_json(sub).await).expect("sub list");
    assert_eq!(sub.current_path, sub_path.to_string_lossy());
    assert_eq!(
        sub.parent_path,
        Some(root_path.to_string_lossy().into_owned())
    );
    assert!(sub.entries.iter().any(|entry| entry.name == "nested.txt"));

    let traversal = format!(
        "/api/fs/list?path={}",
        encode_path(&PathBuf::from(format!(
            "{}/../outside",
            sub_path.to_string_lossy()
        )))
    );
    let refused = http(
        router.clone(),
        with_bearer(request("GET", &traversal), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(refused).await["code"], json!("forbidden"));

    let relative = "/api/fs/list?path=relative%2Fpath";
    let refused = http(
        router.clone(),
        with_bearer(request("GET", relative), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(refused).await["code"], json!("forbidden"));

    std::fs::remove_dir_all(root.path()).expect("remove listed root");
    let gone = http(
        router,
        with_bearer(request("GET", &root_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(gone).await["code"], json!("not_found"));
}

// Session artifacts may live outside the workspace; `/api/fs/file` previews one regular absolute
// file safely, refuses relative/traversal/directory paths and never exposes the host data dir.
#[tokio::test]
async fn fs_file_previews_absolute_documents_and_refuses_unsafe_paths() {
    let root = TempDir::new().expect("artifact root");
    let report = root.path().join("report.md");
    std::fs::write(&report, "# report body").expect("write report");
    let directory = root.path().join("folder");
    std::fs::create_dir(&directory).expect("create directory");
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());

    assert_eq!(
        http(router.clone(), request("GET", "/api/fs/file"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let report_query = format!("/api/fs/file?path={}", encode_path(&report));
    let served = http(
        router.clone(),
        with_bearer(request("GET", &report_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(
        served
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    let body = to_bytes(served.into_body(), 1024 * 1024)
        .await
        .expect("read preview body");
    assert_eq!(&body[..], b"# report body");

    let relative = "/api/fs/file?path=report.md";
    let refused = http(
        router.clone(),
        with_bearer(request("GET", relative), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(refused).await["code"], json!("forbidden"));

    let traversal = format!(
        "/api/fs/file?path={}",
        encode_path(&PathBuf::from(format!(
            "{}/../outside.md",
            root.path().to_string_lossy()
        )))
    );
    let refused = http(
        router.clone(),
        with_bearer(request("GET", &traversal), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(refused).await["code"], json!("forbidden"));

    let directory_query = format!("/api/fs/file?path={}", encode_path(&directory));
    let refused = http(
        router.clone(),
        with_bearer(request("GET", &directory_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(refused).await["code"], json!("forbidden"));

    std::fs::create_dir_all(&r.state.data_dir).expect("host data dir");
    let secret = r.state.data_dir.join("secret.md");
    std::fs::write(&secret, "secret").expect("write host data file");
    let secret_query = format!("/api/fs/file?path={}", encode_path(&secret));
    let refused = http(
        router.clone(),
        with_bearer(request("GET", &secret_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert_eq!(body_json(refused).await["code"], json!("forbidden"));

    let session_documents = r.state.data_dir.join("session-documents").join("thread-1");
    std::fs::create_dir_all(&session_documents).expect("session documents dir");
    let card = session_documents.join("turn-1.md");
    std::fs::write(&card, "# card document").expect("write session document");
    let card_query = format!("/api/fs/file?path={}", encode_path(&card));
    let served = http(
        router,
        with_bearer(request("GET", &card_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(served.status(), StatusCode::OK);
    assert_eq!(
        served
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/plain; charset=utf-8")
    );
    let body = to_bytes(served.into_body(), 1024 * 1024)
        .await
        .expect("read session document body");
    assert_eq!(&body[..], b"# card document");
}

// AC-007: parent navigation walks from a listed directory up to the filesystem root.
#[tokio::test]
async fn fs_list_allows_parent_navigation_to_the_filesystem_root() {
    let root = TempDir::new().expect("project root");
    let child = root.path().join("child");
    std::fs::create_dir_all(&child).expect("create child directory");
    let root_path = std::fs::canonicalize(root.path()).expect("canonical root");
    let child_path = std::fs::canonicalize(&child).expect("canonical child");
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());

    let child_query = format!("/api/fs/list?path={}", encode_path(&child_path));
    let listed = http(
        router.clone(),
        with_bearer(request("GET", &child_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: FsListResponse = serde_json::from_value(body_json(listed).await).expect("child");
    assert_eq!(listed.current_path, child_path.to_string_lossy());
    assert_eq!(
        listed.parent_path,
        Some(root_path.to_string_lossy().into_owned())
    );

    let filesystem_root = PathBuf::from(std::path::MAIN_SEPARATOR.to_string());
    let root_query = format!("/api/fs/list?path={}", encode_path(&filesystem_root));
    let listed = http(
        router,
        with_bearer(request("GET", &root_query), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: FsListResponse =
        serde_json::from_value(body_json(listed).await).expect("filesystem root");
    assert_eq!(listed.current_path, filesystem_root.to_string_lossy());
    assert_eq!(
        listed.parent_path, None,
        "the filesystem root has no parent"
    );
}

/// Percent-encode a path for use as a query value; slashes stay encoded so the path is one value.
fn encode_path(path: &Path) -> String {
    path.to_string_lossy()
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

// AC-018: diagnostics requires auth, is an attachment, bounds the log tail, redacts both text
// surfaces and reports counters from the seeded storage.
#[tokio::test]
async fn diagnostics_export_is_redacted_bounded_and_counter_accurate() {
    let dir = TempDir::new().expect("data dir");
    let data_dir = dir.path().to_path_buf();
    let config_secret = "e".repeat(64);
    let log_secret = "f".repeat(64);
    let pairing_code = "0123456789abcdef0123";
    let json_secret = "diag-json-secret-7b21";
    let env_secret = "sk-ant-diag-9c3";
    std::fs::write(
        data_dir.join("config.toml"),
        format!(
            "display_name = \"diag\"\ntoken = \"{config_secret}\"\npairing_code = \"{pairing_code}\"\n"
        ),
    )
    .expect("write config");
    std::fs::create_dir_all(data_dir.join("logs")).expect("create log dir");
    let filler = "routine log line without secrets\n".repeat(20_000);
    std::fs::write(
        data_dir.join("logs/braid.log"),
        format!(
            "{filler}tail token {log_secret}\n{{\"token\":\"{json_secret}\"}} ANTHROPIC_API_KEY={env_secret}\n"
        ),
    )
    .expect("write log");

    let r = new_rig(HostKind::LocalEmbedded, Some(data_dir)).await;
    r.tokens
        .issue_device_token("laptop")
        .await
        .expect("token one");
    r.tokens
        .issue_device_token("phone")
        .await
        .expect("token two");
    submit_message(&r.runtime, &r.thread_id, "seed a turn").await;
    assert!(
        wait_until(|| async {
            !r.storage
                .list_turns(&r.thread_id)
                .await
                .unwrap_or_default()
                .is_empty()
        })
        .await,
        "a turn must be persisted"
    );

    let router = build_router(r.state.clone());
    assert_eq!(
        http(router.clone(), request("GET", "/api/diagnostics"))
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let exported = http(
        router,
        with_bearer(request("GET", "/api/diagnostics"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(exported.status(), StatusCode::OK);
    assert!(
        exported
            .headers()
            .get("content-disposition")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("attachment")),
        "the bundle must be offered as a download"
    );
    let bundle: DiagnosticsBundle =
        serde_json::from_value(body_json(exported).await).expect("diagnostics bundle");
    assert_eq!(bundle.host.host_id, r.identity.host_id);
    assert!(bundle.config_toml.contains("[redacted]"));
    assert!(!bundle.config_toml.contains(&config_secret));
    assert!(
        !bundle.config_toml.contains(pairing_code),
        "TOML pairing code leaked"
    );
    assert!(bundle.log_tail.len() <= 256 * 1024);
    assert!(bundle.log_tail.contains("[redacted]"));
    assert!(!bundle.log_tail.contains(&log_secret));
    assert!(
        !bundle.log_tail.contains(json_secret),
        "JSON log secret leaked"
    );
    assert!(
        !bundle.log_tail.contains(env_secret),
        "env log secret leaked"
    );
    assert!(bundle.runtime.thread_count >= 1);
    assert!(bundle.runtime.turn_count >= 1);
    assert!(bundle.runtime.device_token_count >= 2);
}

/// Two stacked records returned by a test-local `PullRequestPort`.
fn sample_pull_requests() -> Vec<PullRequestRecord> {
    vec![
        PullRequestRecord {
            number: 11,
            title: "base".to_owned(),
            state: PullRequestState::Open,
            head_branch: "feat/a".to_owned(),
            base_branch: "main".to_owned(),
            stack_order: 1,
            url: "https://github.com/example/repo/pull/11".to_owned(),
        },
        PullRequestRecord {
            number: 12,
            title: "tip".to_owned(),
            state: PullRequestState::Draft,
            head_branch: "feat/b".to_owned(),
            base_branch: "feat/a".to_owned(),
            stack_order: 2,
            url: "https://github.com/example/repo/pull/12".to_owned(),
        },
    ]
}

/// Records every sync request and either replays a stack or reports a failed forge client.
#[derive(Default)]
struct MockPullRequestPort {
    records: Vec<PullRequestRecord>,
    fail: bool,
    requests: Arc<Mutex<Vec<PullRequestSyncRequest>>>,
}

impl MockPullRequestPort {
    fn new(records: Vec<PullRequestRecord>, fail: bool) -> Arc<Self> {
        Arc::new(Self {
            records,
            fail,
            requests: Arc::new(Mutex::new(Vec::new())),
        })
    }
}

impl PullRequestPort for MockPullRequestPort {
    fn sync<'life0, 'async_trait>(
        &'life0 self,
        request: PullRequestSyncRequest,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<PullRequestRecord>, PortError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            self.requests
                .lock()
                .expect("pull request requests")
                .push(request);
            if self.fail {
                return Err(PortError::validation_failed("down"));
            }
            Ok(self.records.clone())
        })
    }
}

struct PullRequestRig {
    _dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    runtime: RuntimeHandle,
    thread_id: String,
    project_id: String,
    port: Arc<MockPullRequestPort>,
}

async fn new_pull_request_rig(fail: bool) -> PullRequestRig {
    let dir = TempDir::new().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().join("db"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage");
    let tokens = TokenService::with_memory_token(storage.clone(), MEMORY_TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let identity = HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    provider.queue_turn(MockTurnScript::default());
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let port = MockPullRequestPort::new(sample_pull_requests(), fail);
    let ports = RuntimePorts {
        pull_request: port.clone(),
        ..RuntimePorts::default()
    };
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        providers.clone(),
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
        ports.clone(),
    )
    .await
    .expect("runtime");
    let project_id = storage
        .create_project("PR demo", dir.path().to_str().expect("path"), "main")
        .await
        .expect("project")
        .project_id;
    let thread_id = create_thread(&runtime, &project_id).await;
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens,
        pairing,
        BlobStore::new(dir.path().join("blobs")),
        runtime.clone(),
        providers,
        identity,
        ServerConfig {
            host_kind: HostKind::LocalEmbedded,
            ..ServerConfig::loopback()
        },
        ServerCollaborators {
            ports,
            ..Default::default()
        },
    );
    PullRequestRig {
        _dir: dir,
        state,
        storage,
        runtime,
        thread_id,
        project_id,
        port,
    }
}

async fn seed_pull_requests(r: &PullRequestRig, records: &[PullRequestRecord]) {
    for record in records {
        r.storage
            .execute_write(&format!(
                "INSERT INTO proj_pull_requests \
                 (pr_id, thread_id, number, url, state, base_branch, head_branch, stack_order, synced_at) \
                 VALUES ('{thread}:{number}', '{thread}', {number}, '{url}', '{state}', \
                 '{base}', '{head}', {order}, {now})",
                thread = r.thread_id,
                number = record.number,
                url = record.url,
                state = record.state.as_str(),
                base = record.base_branch,
                head = record.head_branch,
                order = record.stack_order,
                now = now_ms(),
            ))
            .await
            .expect("seed pull request");
    }
}

async fn pull_request_rows(r: &PullRequestRig) -> Vec<String> {
    r.storage
        .read_string_column(&format!(
            "SELECT number || '|' || url || '|' || state || '|' || base_branch || '|' || \
             head_branch || '|' || stack_order FROM proj_pull_requests \
             WHERE thread_id = '{}' ORDER BY stack_order, number",
            r.thread_id
        ))
        .await
        .expect("read pull requests")
}

async fn thread_event_types(r: &PullRequestRig) -> Vec<String> {
    r.storage
        .read_string_column(&format!(
            "SELECT event_type FROM events WHERE stream_id = 'thread:{}' ORDER BY seq",
            r.thread_id
        ))
        .await
        .expect("read thread events")
}

// AC-015: the listing serves persisted stack rows and refuses an unknown thread.
#[tokio::test]
async fn thread_pull_requests_listing_serves_seeded_rows_and_refuses_unknown_thread() {
    let r = new_pull_request_rig(false).await;
    let seeded = sample_pull_requests();
    seed_pull_requests(&r, &seeded).await;
    let router = build_router(r.state.clone());
    let listed = http(
        router.clone(),
        with_bearer(
            request(
                "GET",
                &format!("/api/threads/{}/pull-requests", r.thread_id),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: PullRequestsResponse =
        serde_json::from_value(body_json(listed).await).expect("pull requests response");
    assert_eq!(listed.pull_requests.len(), 2);
    for (actual, expected) in listed.pull_requests.iter().zip(&seeded) {
        assert_eq!(actual.number, expected.number);
        assert_eq!(actual.url, expected.url);
        assert_eq!(actual.state, expected.state);
        assert_eq!(actual.base_branch, expected.base_branch);
        assert_eq!(actual.head_branch, expected.head_branch);
        assert_eq!(actual.stack_order, expected.stack_order);
    }
    let missing = http(
        router,
        with_bearer(
            request("GET", "/api/threads/unknown/pull-requests"),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

// AC-015: a manual sync is accepted, invokes the injected port for the addressed thread and
// replaces the projection with a persisted `pull_requests_updated` event.
#[tokio::test]
async fn manual_pull_request_sync_calls_port_and_replaces_projection() {
    let r = new_pull_request_rig(false).await;
    let router = build_router(r.state.clone());
    let path = format!("/api/threads/{}/pull-requests/sync", r.thread_id);
    let accepted = http(
        router.clone(),
        with_bearer(request("POST", &path), MEMORY_TOKEN),
    )
    .await;
    assert!(
        accepted.status() == StatusCode::OK || accepted.status() == StatusCode::ACCEPTED,
        "manual sync must be accepted"
    );
    assert!(
        wait_until(|| async { !r.port.requests.lock().expect("requests").is_empty() }).await,
        "the registered port must be called"
    );
    let requests = r.port.requests.lock().expect("requests").clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].thread_id, r.thread_id);
    assert_eq!(requests[0].project_id, r.project_id);

    for _ in 0..200 {
        let _ = r.runtime.run_outbox_once().await.expect("outbox pass");
        if pull_request_rows(&r).await.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let rows = pull_request_rows(&r).await;
    assert_eq!(rows.len(), 2, "both records must replace the projection");
    assert!(rows[0].starts_with("11|https://github.com/example/repo/pull/11|open|main|feat/a|1"));
    assert!(
        rows[1].starts_with("12|https://github.com/example/repo/pull/12|draft|feat/a|feat/b|2")
    );
    assert!(
        thread_event_types(&r)
            .await
            .iter()
            .any(|event_type| event_type == "pull_requests_updated"),
        "the update must be persisted"
    );

    let missing = http(
        router,
        with_bearer(
            request("POST", "/api/threads/unknown/pull-requests/sync"),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

fn git(repo: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git executable");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_git_repo(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    std::fs::create_dir_all(&repo).expect("create repository directory");
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Braid Test"]);
    std::fs::write(repo.join("note.txt"), "initial\n").expect("write tracked file");
    git(&repo, &["add", "note.txt"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

struct CommitRig {
    _dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    provider: Arc<MockProvider>,
    project_id: String,
    workspace_id: String,
    repo: PathBuf,
}

async fn new_commit_rig() -> CommitRig {
    let dir = TempDir::new().expect("temp dir");
    let repo = init_git_repo(dir.path(), "repo");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().join("db"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage");
    let tokens = TokenService::with_memory_token(storage.clone(), MEMORY_TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let identity = HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        BlobStore::new(dir.path().join("blobs")),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime");
    let project_id = storage
        .create_project("Commit demo", repo.to_str().expect("path"), "main")
        .await
        .expect("project")
        .project_id;
    let workspace_id = storage
        .list_workspaces(&project_id)
        .await
        .expect("workspaces")[0]
        .workspace_id
        .clone();
    let state = ServerState::new(
        storage.clone(),
        tokens,
        pairing,
        BlobStore::new(dir.path().join("blobs")),
        runtime,
        providers,
        identity,
        ServerConfig {
            host_kind: HostKind::LocalEmbedded,
            ..ServerConfig::loopback()
        },
    );
    CommitRig {
        _dir: dir,
        state,
        storage,
        provider,
        project_id,
        workspace_id,
        repo,
    }
}

// AC-017: a dirty workspace yields a fast-model message, then a deterministic fallback, while a
// clean workspace and a foreign or unknown workspace are refused.
#[tokio::test]
async fn commit_message_endpoint_resolves_workspace_and_degrades_to_local_fallback() {
    let r = new_commit_rig().await;
    let router = build_router(r.state.clone());
    let path = format!("/api/projects/{}/commit-message", r.project_id);

    std::fs::write(r.repo.join("note.txt"), "changed\n").expect("dirty tracked file");
    r.provider
        .queue_lightweight(Ok("feat: update the file".to_owned()));
    let fast = http(
        router.clone(),
        with_bearer(
            json_request("POST", &path, json!({ "workspace_id": r.workspace_id })),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(fast.status(), StatusCode::OK);
    let fast: CommitMessageResponse =
        serde_json::from_value(body_json(fast).await).expect("commit message");
    assert_eq!(fast.message, "feat: update the file");
    assert_eq!(
        serde_json::to_value(fast.source).expect("source"),
        json!("provider_fast")
    );

    std::fs::write(r.repo.join("note.txt"), "changed again\n").expect("dirty tracked file");
    r.provider.queue_lightweight(Err("down".to_owned()));
    let fallback = http(
        router.clone(),
        with_bearer(
            json_request("POST", &path, json!({ "workspace_id": r.workspace_id })),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(fallback.status(), StatusCode::OK);
    let fallback: CommitMessageResponse =
        serde_json::from_value(body_json(fallback).await).expect("fallback message");
    assert_eq!(
        serde_json::to_value(fallback.source).expect("source"),
        json!("local_fallback")
    );
    let (prefix, _) = fallback
        .message
        .split_once(':')
        .expect("conventional prefix");
    assert!(!prefix.is_empty() && !fallback.message.trim().is_empty());

    git(&r.repo, &["add", "-A"]);
    git(&r.repo, &["commit", "-q", "-m", "update"]);
    let clean = http(
        router.clone(),
        with_bearer(
            json_request("POST", &path, json!({ "workspace_id": r.workspace_id })),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(clean.status(), StatusCode::CONFLICT);
    assert_eq!(body_json(clean).await["code"], json!("invalid_state"));

    let unknown = http(
        router.clone(),
        with_bearer(
            json_request("POST", &path, json!({ "workspace_id": "missing" })),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);

    let other_repo = init_git_repo(r.repo.parent().expect("parent"), "other");
    let other_project = r
        .storage
        .create_project("Other", other_repo.to_str().expect("path"), "main")
        .await
        .expect("other project");
    let other_workspace = r
        .storage
        .list_workspaces(&other_project.project_id)
        .await
        .expect("other workspaces")[0]
        .workspace_id
        .clone();
    let foreign = http(
        router.clone(),
        with_bearer(
            json_request("POST", &path, json!({ "workspace_id": other_workspace })),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(foreign.status(), StatusCode::BAD_REQUEST);
    assert_eq!(body_json(foreign).await["code"], json!("validation_failed"));

    std::fs::write(r.repo.join("note.txt"), "default workspace\n").expect("dirty main workspace");
    r.provider
        .queue_lightweight(Ok("fix: use the main workspace".to_owned()));
    let default_workspace = http(
        router,
        with_bearer(json_request("POST", &path, json!({})), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(default_workspace.status(), StatusCode::OK);
    let default_workspace: CommitMessageResponse =
        serde_json::from_value(body_json(default_workspace).await).expect("default message");
    assert_eq!(default_workspace.message, "fix: use the main workspace");
}

// AC-015: a failing forge client is silent; the sync stays accepted, no rows or error event are
// written, and a later turn is unaffected.
#[tokio::test]
async fn failing_pull_request_port_degrades_silently_without_blocking_turns() {
    let r = new_pull_request_rig(true).await;
    let router = build_router(r.state.clone());
    let path = format!("/api/threads/{}/pull-requests/sync", r.thread_id);
    let accepted = http(
        router.clone(),
        with_bearer(request("POST", &path), MEMORY_TOKEN),
    )
    .await;
    assert!(
        accepted.status() == StatusCode::OK || accepted.status() == StatusCode::ACCEPTED,
        "a failed forge client must not fail the request"
    );
    assert!(
        wait_until(|| async { !r.port.requests.lock().expect("requests").is_empty() }).await,
        "the port must still be called"
    );
    for _ in 0..100 {
        let _ = r.runtime.run_outbox_once().await.expect("outbox pass");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pull_request_rows(&r).await.is_empty());
    assert!(
        !thread_event_types(&r)
            .await
            .iter()
            .any(|event_type| event_type.contains("error") || event_type.contains("failed")),
        "a failed sync must not publish an error event"
    );

    submit_message(&r.runtime, &r.thread_id, "keep working").await;
    assert!(
        wait_until(|| async {
            !r.storage
                .list_turns(&r.thread_id)
                .await
                .unwrap_or_default()
                .is_empty()
        })
        .await,
        "a later turn must still be accepted"
    );
    let again = http(router, with_bearer(request("POST", &path), MEMORY_TOKEN)).await;
    assert!(
        again.status() == StatusCode::OK || again.status() == StatusCode::ACCEPTED,
        "a later manual sync must stay accepted"
    );
}

// Pairing-code redemption regressions: the public POST /api/hosts boundary must refuse hostile
// base URLs before any outbound request, never chase a peer's redirect, and still store a token
// from an ordinary loopback peer. Traceability: pairing redemption SSRF hardening.

/// Render a JSON reply from a local pairing fixture without any additional trait imports.
fn pairing_reply(body: Value) -> Response<Body> {
    let mut response = Response::new(Body::from(body.to_string()));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// A well-formed token reply a local fixture can hand to a successful redemption.
fn fixture_pair_response(token: &str, token_id: &str) -> Value {
    json!({ "token": token, "token_id": token_id, "device_name": "braid" })
}

/// Reply mode of a local pairing fixture: a token, a redirect, a peer refusal or a hanging peer.
#[derive(Clone)]
enum FixtureReply {
    Token(Value),
    Redirect(String),
    Reject,
    Hang,
}

/// Shared state of a counting local pairing fixture.
#[derive(Clone)]
struct FixtureState {
    hits: Arc<std::sync::atomic::AtomicUsize>,
    reply: FixtureReply,
}

async fn fixture_handler(
    axum::extract::State(state): axum::extract::State<FixtureState>,
) -> Response<Body> {
    state.hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    match &state.reply {
        FixtureReply::Token(value) => pairing_reply(value.clone()),
        FixtureReply::Redirect(location) => {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::FOUND;
            response.headers_mut().insert(
                axum::http::header::LOCATION,
                HeaderValue::from_str(location).expect("redirect location"),
            );
            response
        }
        FixtureReply::Reject => {
            let mut response = Response::new(Body::from(
                "{\"code\":\"validation_failed\",\"message\":\"peer rejected the pairing code\"}",
            ));
            *response.status_mut() = StatusCode::BAD_REQUEST;
            response.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            response
        }
        FixtureReply::Hang => {
            tokio::time::sleep(Duration::from_secs(30)).await;
            pairing_reply(fixture_pair_response(
                "never-used-token",
                "never-used-device",
            ))
        }
    }
}

/// Bind a counting axum fixture on an ephemeral loopback port and serve it in the background.
/// Returns its `http://127.0.0.1:<port>` base URL, the shared hit counter and the serving task.
async fn spawn_pairing_fixture(
    reply: FixtureReply,
) -> (
    String,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let state = FixtureState {
        hits: hits.clone(),
        reply,
    };
    let router = Router::new().fallback(fixture_handler).with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local pairing fixture");
    let addr = listener.local_addr().expect("fixture address");
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .await
            .expect("serve local pairing fixture");
    });
    (format!("http://{addr}"), hits, task)
}

// A non-http(s) scheme, embedded userinfo or malformed URL is a validation failure decided before
// any outbound request; neither the registry nor the secret store is mutated.
#[tokio::test]
async fn pairing_redemption_rejects_unsafe_base_urls_before_any_outbound_request() {
    let local = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(local.state.clone());

    // A reachable fixture behind userinfo makes "no outbound request" directly observable.
    let (fixture_url, contacts, fixture_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response(&"a".repeat(64), "userinfo-device"),
    ))
    .await;
    let userinfo_url = format!(
        "http://user:pass@{}",
        fixture_url.trim_start_matches("http://")
    );

    for base_url in ["ftp://127.0.0.1:1", &userinfo_url, "not-a-valid-url"] {
        let rejected = http(
            router.clone(),
            with_bearer(
                json_request(
                    "POST",
                    "/api/hosts",
                    json!({
                        "display_name": "Unsafe",
                        "base_url": base_url,
                        "pairing_code": "code",
                    }),
                ),
                MEMORY_TOKEN,
            ),
        )
        .await;
        assert_eq!(
            rejected.status(),
            StatusCode::BAD_REQUEST,
            "base_url {base_url} must be refused"
        );
        assert_eq!(
            body_json(rejected).await["code"],
            json!("validation_failed")
        );
        assert!(
            local.registry.list().await.expect("list").is_empty(),
            "a rejected base_url must not create a registry row"
        );
    }
    assert_eq!(
        contacts.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the userinfo URL must be rejected before any request reaches the peer"
    );
    assert!(
        local.secrets.snapshot().is_empty(),
        "a rejected redemption must store no secret"
    );
    fixture_task.abort();
}

// A 302 from the pairing peer must not be followed: the redirect target receives no request, the
// registration is refused, and the failure does not echo the target's status or address.
#[tokio::test]
async fn pairing_redemption_never_follows_redirect_and_hides_target_detail() {
    let local = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(local.state.clone());

    // The target hands out a valid token, so following the redirect would register a host.
    let (target_url, target_hits, target_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response(&"b".repeat(64), "redirect-device"),
    ))
    .await;
    let location = format!("{target_url}/api/auth/pair");
    let (origin_url, origin_hits, origin_task) =
        spawn_pairing_fixture(FixtureReply::Redirect(location)).await;

    let rejected = http(
        router,
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "Redirect",
                    "base_url": origin_url,
                    "pairing_code": "code",
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    let status = rejected.status();
    let body = body_json(rejected).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a redirect is a redemption failure, not a successful registration"
    );
    assert_eq!(body["code"], json!("validation_failed"));
    let text = body.to_string();
    assert!(
        !text.contains(&target_url),
        "the failure must not leak the redirect target address"
    );
    assert!(
        !text.contains("302"),
        "the failure must not leak the redirect status"
    );
    assert_eq!(
        target_hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the redirect target must receive no request"
    );
    assert!(
        origin_hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "the origin pairing endpoint must still be contacted"
    );
    assert!(
        local.registry.list().await.expect("list").is_empty(),
        "a redirected redemption must not register a host"
    );
    assert!(local.secrets.snapshot().is_empty());
    target_task.abort();
    origin_task.abort();
}

// An ordinary loopback pairing server still redeems the code into a token persisted for the host.
#[tokio::test]
async fn pairing_redemption_against_loopback_server_stores_returned_token() {
    let local = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(local.state.clone());
    let token = "c".repeat(64);
    let (base_url, hits, fixture_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response(&token, "loopback-device"),
    ))
    .await;

    let created = http(
        router,
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "Loopback",
                    "base_url": base_url,
                    "pairing_code": "code",
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert!(
        created.status().is_success(),
        "loopback redemption should register the host"
    );
    let body = body_json(created).await;
    assert!(
        !body.to_string().contains(&token),
        "the returned token must not be echoed"
    );
    let summary: RemoteHostSummary = serde_json::from_value(body).expect("host summary");
    assert_eq!(summary.base_url, base_url);

    let rows = local.registry.list().await.expect("list");
    assert_eq!(rows.len(), 1, "the host must be persisted");
    assert_eq!(rows[0].token_id, "loopback-device");
    assert!(
        local
            .secrets
            .snapshot()
            .values()
            .any(|value| value == &token),
        "the redeemed token must live in the injected secret store"
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the pairing endpoint must be contacted exactly once"
    );
    fixture_task.abort();
}

// Cross-origin credential rotation on PATCH /api/hosts/{id}: metadata, token id and secret change
// together. Traceability: AC-001, AC-002 and AC-003.

async fn seed_peer(rig: &Rig, base_url: &str, token: &str, token_id: &str) -> RemoteHostSummary {
    rig.registry
        .create(NewRemoteHost {
            display_name: "Peer".to_owned(),
            base_url: base_url.to_owned(),
            token: token.to_owned(),
            token_id: Some(token_id.to_owned()),
        })
        .await
        .expect("seed peer")
}

fn secret_for(rig: &Rig, host_id: &str) -> Option<String> {
    rig.secrets
        .snapshot()
        .get(&format!("remote_host:{host_id}"))
        .cloned()
}

fn assert_fresh_uuid_v7(value: &str, previous: &str) {
    assert_ne!(value, previous, "a rotation must assign a new token id");
    assert_eq!(
        value.len(),
        36,
        "token id must be a hyphenated UUID: {value}"
    );
    assert!(
        value.chars().enumerate().all(|(index, ch)| match index {
            8 | 13 | 18 | 23 => ch == '-',
            _ => ch.is_ascii_hexdigit(),
        }),
        "token id must be a UUID: {value}"
    );
    assert_eq!(
        value.as_bytes()[14],
        b'7',
        "token id must be UUIDv7: {value}"
    );
    assert!(
        matches!(value.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
        "token id must carry a standard UUID variant: {value}"
    );
}

async fn post_host(router: Router, body: Value) -> Response<Body> {
    http(
        router,
        with_bearer(json_request("POST", "/api/hosts", body), MEMORY_TOKEN),
    )
    .await
}

async fn patch_peer(router: Router, host_id: &str, body: Value) -> Response<Body> {
    http(
        router,
        with_bearer(
            json_request("PATCH", &format!("/api/hosts/{host_id}"), body),
            MEMORY_TOKEN,
        ),
    )
    .await
}

async fn assert_api_error(response: Response<Body>, status: StatusCode, code: &str, label: &str) {
    assert_eq!(response.status(), status, "{label}");
    let body = body_json(response).await;
    assert_eq!(body["code"], json!(code), "{label}");
}

#[tokio::test]
async fn patch_cross_origin_without_credentials_is_rejected_without_mutation_or_broadcast() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut rx = r.state.runtime.bus().subscribe_raw();
    let original_token = "a".repeat(64);
    let peer = seed_peer(&r, "http://127.0.0.1:9101", &original_token, "tid-1").await;
    let rows_before = r.registry.list().await.expect("list");
    let secrets_before = r.secrets.snapshot();

    let response = patch_peer(
        router,
        &peer.host_id,
        json!({
            "display_name": "Must not be stored",
            "base_url": "http://127.0.0.1:9102"
        }),
    )
    .await;
    assert_api_error(
        response,
        StatusCode::BAD_REQUEST,
        "validation_failed",
        "a cross-origin edit without credentials must be rejected",
    )
    .await;
    assert_eq!(
        r.registry.list().await.expect("list"),
        rows_before,
        "base_url, ws_url, token_id and metadata must be preserved"
    );
    assert_eq!(
        r.secrets.snapshot(),
        secrets_before,
        "secret must be preserved"
    );
    assert!(
        host_events(&mut rx, Duration::from_millis(250))
            .await
            .is_empty(),
        "a rejected edit must publish no remote_hosts_updated"
    );
}

#[tokio::test]
async fn patch_same_origin_edits_preserve_or_rotate_credentials_without_outbound_probes() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut rx = r.state.runtime.bus().subscribe_raw();
    let old_token = "b".repeat(64);
    let (base_url, pairing_hits, pairing_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response("token-from-pairing", "pair-device-1"),
    ))
    .await;
    let peer = seed_peer(&r, &base_url, &old_token, "tid-1").await;

    // (a) metadata-only edit without credentials.
    let response = patch_peer(
        router.clone(),
        &peer.host_id,
        json!({ "display_name": "Renamed", "enabled": false }),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "metadata-only edit must succeed"
    );
    let summary: RemoteHostSummary =
        serde_json::from_value(body_json(response).await).expect("summary");
    assert_eq!(summary.display_name, "Renamed");
    assert!(!summary.enabled);
    assert_eq!(summary.token_id, "tid-1");
    assert_eq!(
        secret_for(&r, &peer.host_id).as_deref(),
        Some(old_token.as_str())
    );
    assert_eq!(
        host_events(&mut rx, Duration::from_millis(200)).await.len(),
        1
    );

    let response = patch_peer(router.clone(), &peer.host_id, json!({ "enabled": true })).await;
    assert_eq!(response.status(), StatusCode::OK, "re-enable must succeed");
    let _ = host_events(&mut rx, Duration::from_millis(200)).await;

    // (b) same-origin base_url with a trailing slash and no credentials.
    let trailing = format!("{base_url}/");
    let response = patch_peer(
        router.clone(),
        &peer.host_id,
        json!({ "base_url": trailing.clone() }),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "same-origin edit must succeed"
    );
    let summary: RemoteHostSummary =
        serde_json::from_value(body_json(response).await).expect("summary");
    assert_eq!(summary.base_url, trailing);
    assert_eq!(
        summary.ws_url,
        format!("ws://{}/ws/rpc", base_url.trim_start_matches("http://"))
    );
    assert_eq!(summary.token_id, "tid-1");
    assert_eq!(
        secret_for(&r, &peer.host_id).as_deref(),
        Some(old_token.as_str())
    );
    let _ = host_events(&mut rx, Duration::from_millis(200)).await;

    // (c1) omitted base_url with a redeemable pairing code redeems against the stored base_url.
    let response = patch_peer(
        router.clone(),
        &peer.host_id,
        json!({ "pairing_code": "code-1" }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "redemption must succeed");
    let summary: RemoteHostSummary =
        serde_json::from_value(body_json(response).await).expect("summary");
    assert_eq!(summary.token_id, "pair-device-1");
    assert_eq!(
        secret_for(&r, &peer.host_id).as_deref(),
        Some("token-from-pairing")
    );
    assert_eq!(
        pairing_hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "omitted base_url must redeem against the stored base_url exactly once"
    );
    let _ = host_events(&mut rx, Duration::from_millis(200)).await;

    // (c2) same-origin base_url with an explicit token performs zero outbound requests.
    let response = patch_peer(
        router,
        &peer.host_id,
        json!({ "base_url": trailing, "token": "token-same" }),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "explicit-token rotation must succeed"
    );
    let summary: RemoteHostSummary =
        serde_json::from_value(body_json(response).await).expect("summary");
    assert_fresh_uuid_v7(&summary.token_id, "pair-device-1");
    assert_eq!(secret_for(&r, &peer.host_id).as_deref(), Some("token-same"));
    assert_eq!(
        pairing_hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "an explicit token must cause zero outbound pairing requests"
    );
    assert_eq!(
        host_events(&mut rx, Duration::from_millis(200)).await.len(),
        1
    );
    pairing_task.abort();
}

#[tokio::test]
async fn patch_cross_origin_rotation_rolls_back_failures_and_updates_secret_on_success() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut rx = r.state.runtime.bus().subscribe_raw();
    let original_token = "c".repeat(64);
    let peer = seed_peer(&r, "http://127.0.0.1:9101", &original_token, "tid-2").await;
    let (fail_url, fail_hits, fail_task) = spawn_pairing_fixture(FixtureReply::Reject).await;
    let (token_url, token_hits, token_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response("unused-fixture-token", "unused-device"),
    ))
    .await;
    let (redeem_url, redeem_hits, redeem_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response("token-from-new-origin", "device-from-new-origin"),
    ))
    .await;

    // (d) a failing pairing code leaves metadata, token id and secret untouched.
    let rows_before = r.registry.list().await.expect("list");
    let response = patch_peer(
        router.clone(),
        &peer.host_id,
        json!({
            "display_name": "Must not change",
            "base_url": fail_url,
            "pairing_code": "bad-code"
        }),
    )
    .await;
    let status = response.status();
    let body = body_json(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a failed redemption must reject the edit"
    );
    assert_eq!(body["code"], json!("validation_failed"));
    assert!(
        !body.to_string().contains("peer rejected the pairing code"),
        "peer-side failure detail must not leak"
    );
    assert_eq!(r.registry.list().await.expect("list"), rows_before);
    assert_eq!(
        secret_for(&r, &peer.host_id).as_deref(),
        Some(original_token.as_str())
    );
    assert!(
        fail_hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "the pairing code must be redeemed against the new origin"
    );
    assert!(
        host_events(&mut rx, Duration::from_millis(200))
            .await
            .is_empty()
    );

    // (e1) an explicit token rotates the secret and token id with zero outbound requests.
    let response = patch_peer(
        router.clone(),
        &peer.host_id,
        json!({
            "display_name": "After token rotation",
            "base_url": token_url.clone(),
            "token": "token-new"
        }),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "explicit-token cross-origin edit must succeed"
    );
    let summary: RemoteHostSummary =
        serde_json::from_value(body_json(response).await).expect("summary");
    assert_eq!(summary.display_name, "After token rotation");
    assert_eq!(summary.base_url, token_url);
    assert!(summary.enabled);
    assert_fresh_uuid_v7(&summary.token_id, "tid-2");
    assert_eq!(secret_for(&r, &peer.host_id).as_deref(), Some("token-new"));
    assert_eq!(
        token_hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "an explicit token must not contact the new origin"
    );
    assert_eq!(
        host_events(&mut rx, Duration::from_millis(200)).await.len(),
        1
    );

    // (e2) a redeemable pairing code redeems against the new origin and broadcasts the change.
    let previous_id = summary.token_id;
    let response = patch_peer(
        router,
        &peer.host_id,
        json!({
            "display_name": "After pairing rotation",
            "base_url": redeem_url.clone(),
            "pairing_code": "code-new"
        }),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "pairing cross-origin edit must succeed"
    );
    let summary: RemoteHostSummary =
        serde_json::from_value(body_json(response).await).expect("summary");
    assert_eq!(summary.base_url, redeem_url);
    assert_eq!(summary.token_id, "device-from-new-origin");
    assert_ne!(summary.token_id, previous_id);
    assert_eq!(
        secret_for(&r, &peer.host_id).as_deref(),
        Some("token-from-new-origin"),
        "a subsequent credential read must return the newly redeemed token"
    );
    assert_eq!(
        redeem_hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "redemption must reach the new origin exactly once"
    );
    assert_eq!(
        host_events(&mut rx, Duration::from_millis(200)).await.len(),
        1
    );
    fail_task.abort();
    token_task.abort();
    redeem_task.abort();
}

#[tokio::test]
async fn unsafe_base_urls_are_rejected_by_post_and_patch_before_outbound_requests() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut rx = r.state.runtime.bus().subscribe_raw();
    let (fixture_url, hits, fixture_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response(&"d".repeat(64), "unsafe-device"),
    ))
    .await;
    let original_token = "e".repeat(64);
    let peer = seed_peer(&r, "http://127.0.0.1:9101", &original_token, "tid-3").await;
    let authority = fixture_url.trim_start_matches("http://");
    let unsafe_urls = vec![
        format!("{fixture_url}/?next=x"),
        format!("{fixture_url}/#fragment"),
        format!("http://user:pass@{authority}"),
        "http://".to_owned(),
        "http:///path".to_owned(),
        format!("{fixture_url}/ "),
        format!("{fixture_url}/\u{0001}"),
        "ftp://127.0.0.1:1".to_owned(),
        "not-a-url".to_owned(),
    ];
    let rows_before = r.registry.list().await.expect("list");

    for base_url in unsafe_urls {
        let post = post_host(
            router.clone(),
            json!({
                "display_name": "Unsafe",
                "base_url": base_url,
                "pairing_code": "code"
            }),
        )
        .await;
        assert_api_error(
            post,
            StatusCode::BAD_REQUEST,
            "validation_failed",
            &format!("POST must reject base_url {base_url}"),
        )
        .await;
        let patch = patch_peer(
            router.clone(),
            &peer.host_id,
            json!({ "base_url": base_url, "pairing_code": "code" }),
        )
        .await;
        assert_api_error(
            patch,
            StatusCode::BAD_REQUEST,
            "validation_failed",
            &format!("PATCH must reject base_url {base_url}"),
        )
        .await;
    }

    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no unsafe base_url may cause an outbound request"
    );
    assert_eq!(
        r.registry.list().await.expect("list"),
        rows_before,
        "no unsafe base_url may add or change a row"
    );
    assert!(
        host_events(&mut rx, Duration::from_millis(250))
            .await
            .is_empty()
    );
    fixture_task.abort();
}

#[tokio::test]
async fn dual_and_blank_credentials_are_rejected_without_outbound_requests_or_mutation() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut rx = r.state.runtime.bus().subscribe_raw();
    let (fixture_url, hits, fixture_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response(&"f".repeat(64), "credential-device"),
    ))
    .await;
    let original_token = "g".repeat(64);
    let peer = seed_peer(&r, "http://127.0.0.1:9101", &original_token, "tid-4").await;
    let rows_before = r.registry.list().await.expect("list");
    let cases = vec![
        json!({
            "display_name": "Dual",
            "base_url": fixture_url,
            "pairing_code": "code",
            "token": "h".repeat(64)
        }),
        json!({
            "display_name": "Blank token",
            "base_url": fixture_url,
            "token": "   "
        }),
        json!({
            "display_name": "Empty pairing code",
            "base_url": fixture_url,
            "pairing_code": ""
        }),
        json!({
            "display_name": "Whitespace pairing code",
            "base_url": fixture_url,
            "pairing_code": " \t "
        }),
    ];

    for body in cases {
        let post = post_host(router.clone(), body.clone()).await;
        assert_api_error(
            post,
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "POST with dual or blank credentials must fail",
        )
        .await;
        let patch = patch_peer(router.clone(), &peer.host_id, body).await;
        assert_api_error(
            patch,
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "PATCH with dual or blank credentials must fail",
        )
        .await;
    }

    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "invalid credentials must never be redeemed"
    );
    assert_eq!(r.registry.list().await.expect("list"), rows_before);
    assert!(
        host_events(&mut rx, Duration::from_millis(250))
            .await
            .is_empty()
    );
    fixture_task.abort();
}

#[tokio::test]
async fn patch_unknown_host_with_pairing_code_returns_not_found_before_any_outbound_request() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let (fixture_url, hits, fixture_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response(&"i".repeat(64), "unknown-device"),
    ))
    .await;
    let rows_before = r.registry.list().await.expect("list");

    for body in [
        json!({ "pairing_code": "code" }),
        json!({ "base_url": fixture_url, "pairing_code": "code" }),
    ] {
        let response = patch_peer(router.clone(), "unknown-host", body).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_json(response).await["code"], json!("not_found"));
    }
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "an unknown host must never be redeemed"
    );
    assert_eq!(r.registry.list().await.expect("list"), rows_before);
    fixture_task.abort();
}

#[tokio::test]
async fn patch_pairing_redirect_and_timeout_fail_generically_without_leaking_or_mutating() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut rx = r.state.runtime.bus().subscribe_raw();
    let original_token = "j".repeat(64);
    let peer = seed_peer(&r, "http://127.0.0.1:9101", &original_token, "tid-5").await;
    let rows_before = r.registry.list().await.expect("list");
    let secrets_before = r.secrets.snapshot();

    // A redirect target would hand out a valid token if the client followed it.
    let (target_url, target_hits, target_task) = spawn_pairing_fixture(FixtureReply::Token(
        fixture_pair_response(&"k".repeat(64), "target-device"),
    ))
    .await;
    let location = format!("{target_url}/api/auth/pair");
    let (origin_url, origin_hits, origin_task) =
        spawn_pairing_fixture(FixtureReply::Redirect(location.clone())).await;
    let response = patch_peer(
        router.clone(),
        &peer.host_id,
        json!({ "base_url": origin_url, "pairing_code": "code" }),
    )
    .await;
    let status = response.status();
    let body = body_json(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a 302 must be a generic 400"
    );
    assert_eq!(body["code"], json!("validation_failed"));
    let text = body.to_string();
    assert!(!text.contains(&target_url), "redirect target must not leak");
    assert!(!text.contains(&location), "redirect location must not leak");
    assert!(!text.contains("302"), "redirect status must not leak");
    assert_eq!(
        target_hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the redirect target must receive no request"
    );
    assert!(
        origin_hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "the origin pairing endpoint must be contacted"
    );
    assert_eq!(r.registry.list().await.expect("list"), rows_before);
    assert_eq!(r.secrets.snapshot(), secrets_before);
    assert!(
        host_events(&mut rx, Duration::from_millis(200))
            .await
            .is_empty()
    );

    // A peer that never answers must fail generically within a bounded wait.
    let (hang_url, _, hang_task) = spawn_pairing_fixture(FixtureReply::Hang).await;
    let response = tokio::time::timeout(
        Duration::from_secs(15),
        patch_peer(
            router,
            &peer.host_id,
            json!({ "base_url": hang_url, "pairing_code": "code" }),
        ),
    )
    .await
    .expect("pairing redemption must use a bounded timeout");
    let status = response.status();
    let body = body_json(response).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a timeout must be a generic 400"
    );
    assert_eq!(body["code"], json!("validation_failed"));
    assert_eq!(r.registry.list().await.expect("list"), rows_before);
    assert_eq!(r.secrets.snapshot(), secrets_before);
    assert!(
        host_events(&mut rx, Duration::from_millis(200))
            .await
            .is_empty()
    );
    target_task.abort();
    origin_task.abort();
    hang_task.abort();
}

fn with_cookie(mut req: Request<Body>, token: &str) -> Request<Body> {
    req.headers_mut().insert(
        "cookie",
        HeaderValue::from_str(&format!("braid_session={token}")).expect("cookie header"),
    );
    req
}

// AC-020: peer credentials are a Bearer-only POST with a no-store response; GET and a CSRF-valid
// Cookie POST must never disclose the stored token.
#[tokio::test]
async fn host_credentials_are_post_only_bearer_only_and_never_cached() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let token = "b".repeat(64);
    let peer = seed_peer(&r, "http://127.0.0.1:9201", &token, "tid-credentials").await;
    let router = build_router(r.state.clone());
    let path = format!("/api/hosts/{}/credentials", peer.host_id);

    let get = http(
        router.clone(),
        with_bearer(request("GET", &path), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(
        get.status(),
        StatusCode::METHOD_NOT_ALLOWED,
        "GET /credentials must be refused with 405"
    );

    let (cookie, _) = r
        .tokens
        .issue_device_token("browser")
        .await
        .expect("session token");
    let mut cookie_post = request("POST", &path);
    cookie_post
        .headers_mut()
        .insert("host", HeaderValue::from_static("127.0.0.1:9999"));
    cookie_post
        .headers_mut()
        .insert("origin", HeaderValue::from_static("http://127.0.0.1:9999"));
    cookie_post
        .headers_mut()
        .insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    let refused = http(router.clone(), with_cookie(cookie_post, &cookie)).await;
    assert_eq!(
        refused.status(),
        StatusCode::FORBIDDEN,
        "a Cookie POST must never read peer credentials"
    );
    let refused_body = body_json(refused).await;
    assert!(
        !refused_body.to_string().contains(&token),
        "a refused credential read must not leak the token"
    );

    let allowed = http(router, with_bearer(request("POST", &path), MEMORY_TOKEN)).await;
    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(
        allowed
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store"),
        "credential responses must never be cached"
    );
    let credentials: RemoteHostCredentialsResponse =
        serde_json::from_value(body_json(allowed).await).expect("credentials");
    assert_eq!(credentials.token, token);
}

// Hidden "No Project" space routes: additive schema plus a hidden-space lifecycle that never
// leaks into the ordinary project listing.
#[tokio::test]
async fn no_project_routes_require_additive_hidden_schema_columns() {
    let r = new_no_project_rig().await;
    let projects = r
        .storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_projects')")
        .await
        .expect("project columns");
    assert!(
        projects.iter().any(|name| name == "hidden"),
        "proj_projects must expose a hidden column"
    );
    let threads = r
        .storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_threads')")
        .await
        .expect("thread columns");
    assert!(
        threads.iter().any(|name| name == "archived_at"),
        "proj_threads must expose an archived_at column"
    );
}

#[tokio::test]
async fn no_project_get_is_404_before_the_space_is_ensured() {
    let r = new_no_project_rig().await;
    let router = build_router(r.state.clone());
    let response = http(
        router,
        with_bearer(request("GET", "/api/no-project"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "the hidden space must not exist before POST"
    );
}

#[tokio::test]
async fn no_project_post_is_idempotent_and_its_threads_route_is_not_404() {
    let r = new_no_project_rig().await;
    let router = build_router(r.state.clone());

    let created = http(
        router.clone(),
        with_bearer(request("POST", "/api/no-project"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(
        created.status(),
        StatusCode::OK,
        "POST /api/no-project must create the hidden space"
    );
    let created: Value = body_json(created).await;
    assert_eq!(
        created["project_id"],
        json!("no-project"),
        "the hidden project must carry the stable id"
    );
    assert_eq!(created["name"], json!("No Project"));

    let again = http(
        router.clone(),
        with_bearer(request("POST", "/api/no-project"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(again.status(), StatusCode::OK, "a second POST must succeed");
    let again: Value = body_json(again).await;
    assert_eq!(
        again["project_id"],
        json!("no-project"),
        "a second POST must keep the same hidden id"
    );

    let listed = http(
        router.clone(),
        with_bearer(request("GET", "/api/projects"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: Value = body_json(listed).await;
    assert!(
        listed["projects"]
            .as_array()
            .expect("project array")
            .iter()
            .all(|project| project["project_id"] != json!("no-project")),
        "GET /api/projects must never list the hidden space"
    );

    let threads = http(
        router,
        with_bearer(
            request("GET", "/api/projects/no-project/threads"),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(
        threads.status(),
        StatusCode::OK,
        "the hidden project's thread list must be readable instead of 404"
    );
    let threads: Value = body_json(threads).await;
    assert_eq!(
        threads["threads"],
        json!([]),
        "a fresh hidden space has no threads"
    );
}

#[tokio::test]
async fn archived_threads_route_lists_archives_and_excludes_them_from_normal_lists() {
    let rig = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(rig.state.clone());
    let project_id = rig
        .storage
        .list_projects()
        .await
        .expect("projects")
        .into_iter()
        .next()
        .expect("seeded project")
        .project_id;
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET archived_at = {} WHERE thread_id = '{}'",
            now_ms(),
            rig.thread_id
        ))
        .await
        .expect("archive thread row");

    let archived = http(
        router.clone(),
        with_bearer(request("GET", "/api/archived-threads"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(
        archived.status(),
        StatusCode::OK,
        "GET /api/archived-threads must be a real route"
    );
    let archived: Value = body_json(archived).await;
    assert!(
        archived["threads"]
            .as_array()
            .expect("archived threads array")
            .iter()
            .any(|t| t["thread_id"] == json!(rig.thread_id)),
        "the archived thread must appear in ThreadsResponse"
    );

    let project_threads = http(
        router.clone(),
        with_bearer(
            request("GET", &format!("/api/projects/{project_id}/threads")),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(project_threads.status(), StatusCode::OK);
    let project_threads: Value = body_json(project_threads).await;
    assert!(
        project_threads["threads"]
            .as_array()
            .expect("threads array")
            .iter()
            .all(|t| t["thread_id"] != json!(rig.thread_id)),
        "project thread listing must exclude archived threads"
    );

    let recent = http(
        router,
        with_bearer(request("GET", "/api/recent-threads"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(recent.status(), StatusCode::OK);
    let recent: Value = body_json(recent).await;
    assert!(
        recent["threads"]
            .as_array()
            .expect("recent threads array")
            .iter()
            .all(|t| t["thread_id"] != json!(rig.thread_id)),
        "recent thread listing must exclude archived threads"
    );
}

// WP-7: a huge directory listing is capped instead of returning every entry.
#[tokio::test]
async fn fs_list_caps_large_directory_entries() {
    let root = TempDir::new().expect("project root");
    for index in 0..1050 {
        std::fs::write(root.path().join(format!("file-{index:04}.txt")), b"x")
            .expect("write fixture file");
    }
    let root_path = std::fs::canonicalize(root.path()).expect("canonical root");
    let r = new_rig(HostKind::RemoteHeadless, None).await;
    let router = build_router(r.state.clone());
    let query = format!("/api/fs/list?path={}", encode_path(&root_path));
    let listed = http(router, with_bearer(request("GET", &query), MEMORY_TOKEN)).await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: FsListResponse = serde_json::from_value(body_json(listed).await).expect("fs list");
    assert_eq!(
        listed.entries.len(),
        1000,
        "a directory listing must be capped at 1000 entries"
    );
    assert_eq!(listed.entries[0].name, "file-0000.txt");
}

// WP-7: one token hammering fs/list hits the per-token bucket and answers 429.
#[tokio::test]
async fn fs_list_rate_limits_a_hammering_token() {
    let root = TempDir::new().expect("project root");
    let root_path = std::fs::canonicalize(root.path()).expect("canonical root");
    let r = new_rig(HostKind::RemoteHeadless, None).await;
    let router = build_router(r.state.clone());
    let query = format!("/api/fs/list?path={}", encode_path(&root_path));
    let mut limited_body = None;
    for _ in 0..64 {
        let response = http(
            router.clone(),
            with_bearer(request("GET", &query), MEMORY_TOKEN),
        )
        .await;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            limited_body = Some(body_json(response).await);
            break;
        }
        assert_eq!(response.status(), StatusCode::OK);
    }
    let body = limited_body.expect("hammering fs/list must eventually return 429");
    assert_eq!(body["code"], json!("rate_limited"), "{body}");
}

struct CspTestAssets;

impl braid_server::StaticAssets for CspTestAssets {
    fn get(&self, path: &str) -> Option<(&'static [u8], &'static str)> {
        match path {
            "index.html" => Some((
                b"<!doctype html><title>braid csp</title>",
                "text/html; charset=utf-8",
            )),
            _ => None,
        }
    }
}

fn assert_strict_csp(headers: &Response<Body>, label: &str) {
    let csp = headers
        .headers()
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(
        csp.contains("default-src 'self'"),
        "{label}: missing default-src: {csp}"
    );
    assert!(
        csp.contains("object-src 'none'"),
        "{label}: missing object-src: {csp}"
    );
    assert!(
        csp.contains("frame-ancestors 'none'"),
        "{label}: missing frame-ancestors: {csp}"
    );
    assert!(
        csp.contains("connect-src 'self'"),
        "{label}: missing same-origin connect-src: {csp}"
    );
    assert!(
        csp.contains("https://peer.example:8443") && csp.contains("wss://peer.example:8443"),
        "{label}: enabled peer origins must be allowed: {csp}"
    );
    assert!(
        !csp.contains("http: https: ws: wss:"),
        "{label}: CSP must not open connect-src to every origin: {csp}"
    );
    assert!(
        !csp.contains("disabled.example"),
        "{label}: a disabled peer must not be allowed: {csp}"
    );
}

// WP-7: hosted SPA HTML (web_dist and embedded) carries a strict CSP built from enabled peers.
#[tokio::test]
async fn static_html_responses_carry_strict_csp_with_registered_peer_origins() {
    let r = new_rig(HostKind::RemoteHeadless, None).await;
    r.registry
        .create(NewRemoteHost {
            display_name: "Enabled peer".to_owned(),
            base_url: "https://peer.example:8443/api".to_owned(),
            token: "a".repeat(64),
            token_id: None,
        })
        .await
        .expect("enabled peer");
    r.registry
        .create(NewRemoteHost {
            display_name: "Disabled peer".to_owned(),
            base_url: "http://disabled.example:9000".to_owned(),
            token: "b".repeat(64),
            token_id: Some("disabled-token".to_owned()),
        })
        .await
        .expect("disabled peer");
    let disabled = r
        .registry
        .list()
        .await
        .expect("list hosts")
        .into_iter()
        .find(|host| host.display_name == "Disabled peer")
        .expect("disabled peer row");
    r.registry
        .update(
            &disabled.host_id,
            braid_core::host_registry::RemoteHostUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .expect("disable peer");

    let dist = TempDir::new().expect("dist dir");
    std::fs::create_dir_all(dist.path().join("assets")).expect("assets dir");
    std::fs::write(
        dist.path().join("index.html"),
        "<!doctype html><title>web dist</title>",
    )
    .expect("index");
    std::fs::write(dist.path().join("assets/app.js"), "console.log('braid');").expect("asset");

    let web_config = ServerConfig {
        web_dist: Some(dist.path().to_path_buf()),
        ..r.state.config.clone()
    };
    let web_state = ServerState::with_collaborators(
        r.storage.clone(),
        r.tokens.clone(),
        r.pairing.clone(),
        BlobStore::new(r.dir.path().join("blobs")),
        r.runtime.clone(),
        r.providers.clone(),
        r.identity.clone(),
        web_config,
        ServerCollaborators {
            host_registry: Some(r.registry.clone()),
            data_dir: r.data_dir.clone(),
            ..Default::default()
        },
    );
    let router = build_router(web_state);
    for path in ["/", "/projects/demo"] {
        let response = http(router.clone(), request("GET", path)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_strict_csp(&response, path);
    }
    let asset = http(router, request("GET", "/assets/app.js")).await;
    assert_eq!(asset.status(), StatusCode::OK);

    let embedded_config = ServerConfig {
        web_dist: None,
        ..r.state.config.clone()
    };
    let embedded_state = ServerState::with_collaborators(
        r.storage.clone(),
        r.tokens.clone(),
        r.pairing.clone(),
        BlobStore::new(r.dir.path().join("blobs")),
        r.runtime.clone(),
        r.providers.clone(),
        r.identity.clone(),
        embedded_config,
        ServerCollaborators {
            host_registry: Some(r.registry.clone()),
            data_dir: r.data_dir.clone(),
            embedded_web: Some(Arc::new(CspTestAssets)),
            ..Default::default()
        },
    );
    let embedded_router = build_router(embedded_state);
    let embedded = http(embedded_router, request("GET", "/")).await;
    assert_eq!(embedded.status(), StatusCode::OK);
    assert_strict_csp(&embedded, "embedded index");
}

// WP-7: commit-message drafting is token-bucket limited per token even before project lookup.
#[tokio::test]
async fn commit_message_rate_limits_a_hammering_token() {
    let r = new_rig(HostKind::RemoteHeadless, None).await;
    let router = build_router(r.state.clone());
    let path = "/api/projects/missing/commit-message";
    let mut limited_body = None;
    for _ in 0..16 {
        let response = http(
            router.clone(),
            with_bearer(json_request("POST", path, json!({})), MEMORY_TOKEN),
        )
        .await;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            limited_body = Some(body_json(response).await);
            break;
        }
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let body = limited_body.expect("hammering commit-message must eventually return 429");
    assert_eq!(body["code"], json!("rate_limited"), "{body}");
}

#[tokio::test]
async fn network_proxy_api_reads_saves_and_rejects_invalid_settings() {
    let rig = new_rig(HostKind::LocalEmbedded, None).await;
    let proxy = ProxyRuntime::start_with_sources(
        &rig.data_dir,
        Arc::new(|| SystemProxy::None),
        Arc::new(|_| None),
    )
    .await
    .expect("proxy runtime");
    let state = ServerState::with_collaborators(
        rig.storage.clone(),
        rig.tokens.clone(),
        rig.pairing.clone(),
        BlobStore::new(rig.dir.path().join("blobs")),
        rig.runtime.clone(),
        rig.providers.clone(),
        rig.identity.clone(),
        ServerConfig {
            host_kind: HostKind::LocalEmbedded,
            ..ServerConfig::loopback()
        },
        ServerCollaborators {
            host_registry: Some(rig.registry.clone()),
            data_dir: rig.data_dir.clone(),
            supports_sdk_bridge: true,
            proxy: Some(proxy),
            ..Default::default()
        },
    );
    let router = build_router(state);

    let initial = http(
        router.clone(),
        with_bearer(request("GET", "/api/network-proxy"), MEMORY_TOKEN),
    )
    .await;
    assert_eq!(initial.status(), StatusCode::OK);
    let initial = body_json(initial).await;
    assert_eq!(
        initial,
        json!({
            "mode": "auto",
            "manual_url": null,
            "effective_url": null,
            "source": "none",
            "error": null,
        })
    );

    let saved = http(
        router.clone(),
        with_bearer(
            json_request(
                "PATCH",
                "/api/network-proxy",
                json!({"mode": "manual", "manual_url": "socks5://u:p%40ss@127.0.0.1:1080"}),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let saved = body_json(saved).await;
    assert_eq!(
        saved,
        json!({
            "mode": "manual",
            "manual_url": "socks5://u:p%40ss@127.0.0.1:1080",
            "effective_url": "socks5://u:p%40ss@127.0.0.1:1080",
            "source": "manual",
            "error": null,
        })
    );
    let persisted = std::fs::read_to_string(rig.data_dir.join("network-proxy.json"))
        .expect("persisted setting");
    let persisted: Value = serde_json::from_str(&persisted).expect("valid persisted JSON");
    assert_eq!(persisted["mode"], json!("manual"));

    let rejected = http(
        router.clone(),
        with_bearer(
            json_request(
                "PATCH",
                "/api/network-proxy",
                json!({"mode": "manual", "manual_url": "https://proxy.example:443"}),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    let rejected = body_json(rejected).await;
    assert_eq!(rejected["code"], json!("validation_failed"));

    let bad_mode = http(
        router.clone(),
        with_bearer(
            json_request(
                "PATCH",
                "/api/network-proxy",
                json!({"mode": "pac", "manual_url": null}),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert_eq!(bad_mode.status(), StatusCode::BAD_REQUEST);

    let still_manual = http(
        router,
        with_bearer(request("GET", "/api/network-proxy"), MEMORY_TOKEN),
    )
    .await;
    let still_manual = body_json(still_manual).await;
    assert_eq!(still_manual["mode"], json!("manual"));
    assert_eq!(
        still_manual["manual_url"],
        json!("socks5://u:p%40ss@127.0.0.1:1080")
    );
}

#[tokio::test]
async fn host_list_mutation_publishes_remote_hosts_observer_event() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let router = build_router(r.state.clone());
    let mut hook_events = r.state.runtime.subscribe_hook_events();
    let token = "b".repeat(64);
    let created = http(
        router,
        with_bearer(
            json_request(
                "POST",
                "/api/hosts",
                json!({
                    "display_name": "Observer",
                    "base_url": "http://127.0.0.1:9222",
                    "token": token,
                }),
            ),
            MEMORY_TOKEN,
        ),
    )
    .await;
    assert!(created.status().is_success(), "host create should succeed");
    let event = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let event = hook_events.recv().await.expect("hook stream open");
            if event.event == HookEventKind::RemoteHostsUpdated {
                return event;
            }
        }
    })
    .await
    .expect("remote_hosts.updated observer event");
    assert!(event.event_id.starts_with("detached:"));
    assert_eq!(
        event.data["hosts"].as_array().expect("hosts array").len(),
        1
    );
    assert_eq!(event.data["hosts"][0]["display_name"], "Observer");
    assert!(
        braid_core::runtime::hooks::list_hook_runs(&r.storage, 10)
            .await
            .expect("hook runs")
            .is_empty(),
        "empty hooks.toml must not enqueue a run_hook effect"
    );
}

#[tokio::test]
async fn catalog_forwarder_publishes_providers_observer_event() {
    let r = new_rig(HostKind::LocalEmbedded, None).await;
    let mut hook_events = r.state.runtime.subscribe_hook_events();
    let mut wire = r.state.runtime.bus().subscribe_raw();
    let (updates_tx, updates_rx) = tokio::sync::watch::channel(0_u64);
    let forwarder = braid_server::assembly::spawn_catalog_forwarder(
        r.state.runtime.clone(),
        r.providers.clone(),
        "host-test".to_owned(),
        updates_rx,
    );
    updates_tx.send(1).expect("catalog update");
    let event = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let event = hook_events.recv().await.expect("hook stream open");
            if event.event == HookEventKind::ProvidersUpdated {
                return event;
            }
        }
    })
    .await
    .expect("providers.updated observer event");
    assert!(event.event_id.starts_with("detached:"));
    assert!(event.data["providers"].is_array());

    let envelope = tokio::time::timeout(Duration::from_secs(2), wire.recv())
        .await
        .expect("wire event")
        .expect("bus open");
    assert_eq!(envelope.stream_id, "host:host-test");
    assert_eq!(envelope.seq, 0);
    assert!(envelope.hook_event_id.is_none());
    assert!(matches!(
        envelope.event,
        ServerEvent::ProvidersUpdated { .. }
    ));
    assert!(
        braid_core::runtime::hooks::list_hook_runs(&r.storage, 10)
            .await
            .expect("hook runs")
            .is_empty(),
        "empty hooks.toml must not enqueue a run_hook effect"
    );
    forwarder.abort();
}
