//! Integration coverage for the local official-plan provider quota routes.
//!
//! A fake probe and atomic clock are injected through `ServerCollaborators.provider_quotas`, so the
//! tests prove authentication, the local-host guard, manual cooldown behavior and provider-id
//! validation without spawning local CLIs.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use braid_adapters::quota::{ProviderQuotaService, QuotaProbe, QuotaProvider, QuotaReadOutcome};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::host::HostKind;
use braid_protocol::http::{ProviderQuotaGroup, ProviderQuotaStatus, ProviderQuotaWindow};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct FakeProbe {
    calls: Mutex<Vec<QuotaProvider>>,
}

impl FakeProbe {
    fn calls(&self) -> Vec<QuotaProvider> {
        self.calls.lock().expect("calls lock").clone()
    }

    fn clear_calls(&self) {
        self.calls.lock().expect("calls lock").clear();
    }
}

#[async_trait]
impl QuotaProbe for FakeProbe {
    async fn read(&self, provider: QuotaProvider) -> QuotaReadOutcome {
        self.calls.lock().expect("calls lock").push(provider);
        QuotaReadOutcome {
            status: ProviderQuotaStatus::Ready,
            plan: Some("plus".to_owned()),
            groups: vec![ProviderQuotaGroup {
                id: format!("{}-group", provider.id()),
                name: provider.display_name().to_owned(),
                windows: vec![ProviderQuotaWindow {
                    id: "session".to_owned(),
                    window_minutes: Some(300),
                    remaining_percent: 75.0,
                    used_percent: 25.0,
                    resets_at: Some(1_900_000_000),
                    reset_text: None,
                    label: None,
                }],
            }],
            message: None,
            hint: None,
            raw_output: Some("raw".to_owned()),
            duration_ms: Some(4),
            exit_code: Some(0),
        }
    }
}

struct Rig {
    _dir: TempDir,
    router: axum::Router,
    probe: Arc<FakeProbe>,
    clock: Arc<AtomicI64>,
}

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn rig(host_kind: HostKind) -> Rig {
    let dir = TempDir::new().expect("temp dir");
    let storage = Storage::open(config(dir.path()))
        .await
        .expect("storage opens");
    let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let identity = HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    let providers: Arc<dyn braid_core::ports::ProviderRegistry> =
        Arc::new(MockRegistry::new(vec![provider]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime spawns");
    let probe = Arc::new(FakeProbe {
        calls: Mutex::new(Vec::new()),
    });
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let clock_handle = clock.clone();
    let clock_fn: Arc<dyn Fn() -> i64 + Send + Sync> =
        Arc::new(move || clock_handle.load(Ordering::SeqCst));
    let probe_dyn: Arc<dyn QuotaProbe> = probe.clone();
    let quotas = ProviderQuotaService::with_probe(probe_dyn, clock_fn);
    let collaborators = ServerCollaborators {
        ports: RuntimePorts::default(),
        data_dir: dir.path().to_path_buf(),
        provider_quotas: Some(quotas),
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
        ServerConfig {
            bind: "127.0.0.1:0".parse().expect("loopback"),
            web_dist: None,
            allowed_origins: Vec::new(),
            allow_non_loopback: false,
            pairing_required: false,
            host_kind,
            ws_delta_coalesce_ms: 10,
        },
        collaborators,
    );
    Rig {
        _dir: dir,
        router: build_router(state),
        probe,
        clock,
    }
}

fn with_connect(mut request: Request<Body>) -> Request<Body> {
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    request
}

fn get_request(path: &str, authenticated: bool) -> Request<Body> {
    let mut builder = Request::builder().method("GET").uri(path);
    if authenticated {
        builder = builder.header("authorization", format!("Bearer {TOKEN}"));
    }
    with_connect(builder.body(Body::empty()).expect("request"))
}

fn post_request(path: &str, authenticated: bool, body: Option<Value>) -> Request<Body> {
    let mut builder = Request::builder().method("POST").uri(path);
    if authenticated {
        builder = builder.header("authorization", format!("Bearer {TOKEN}"));
    }
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    with_connect(builder.body(body).expect("request"))
}

async fn send(rig: &Rig, request: Request<Body>) -> (StatusCode, Value) {
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

fn snapshot_ids(body: &Value) -> Vec<&str> {
    body["snapshots"]
        .as_array()
        .expect("snapshots")
        .iter()
        .map(|snapshot| snapshot["provider_id"].as_str().expect("provider_id"))
        .collect()
}

fn snapshot<'a>(body: &'a Value, provider_id: &str) -> &'a Value {
    body["snapshots"]
        .as_array()
        .expect("snapshots")
        .iter()
        .find(|snapshot| snapshot["provider_id"].as_str() == Some(provider_id))
        .expect("snapshot exists")
}

#[tokio::test]
async fn provider_quota_routes_require_authentication() {
    let rig = rig(HostKind::LocalEmbedded).await;
    let (status, _) = send(&rig, get_request("/api/provider-quotas", false)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(
        &rig,
        post_request("/api/provider-quotas/refresh", false, Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(rig.probe.calls().is_empty());
}

#[tokio::test]
async fn provider_quota_get_returns_local_snapshots_and_refresh_respects_cooldown() {
    let rig = rig(HostKind::LocalEmbedded).await;
    let start = rig.clock.load(Ordering::SeqCst);

    let (status, body) = send(&rig, get_request("/api/provider-quotas", true)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        snapshot_ids(&body),
        vec!["claude", "codex", "opencode", "antigravity"]
    );
    assert_eq!(body["generated_at"], json!(start));
    assert_eq!(body["manual_cooldown_secs"], json!(60));
    assert_eq!(body["auto_refresh_secs"], json!(300));
    assert_eq!(body["cache_ttl_secs"], json!(60));
    assert_eq!(snapshot(&body, "claude")["status"], json!("ready"));
    assert_eq!(
        snapshot(&body, "claude")["groups"][0]["windows"][0]["remaining_percent"],
        json!(75.0)
    );
    assert_eq!(snapshot(&body, "opencode")["status"], json!("unsupported"));
    assert_eq!(
        rig.probe.calls(),
        vec![
            QuotaProvider::Claude,
            QuotaProvider::Codex,
            QuotaProvider::Antigravity
        ]
    );

    // Immediate manual refresh is inside the 60 s cooldown and must not call the probe.
    rig.probe.clear_calls();
    let (status, body) = send(
        &rig,
        post_request(
            "/api/provider-quotas/refresh",
            true,
            Some(json!({ "provider_id": "claude" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(rig.probe.calls().is_empty());
    assert_eq!(snapshot(&body, "claude")["updated_at"], json!(start));

    // Refresh-all immediately is also fully cooled down.
    let (status, _) = send(
        &rig,
        post_request("/api/provider-quotas/refresh", true, Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(rig.probe.calls().is_empty());

    // Advancing the clock past the cooldown allows the named provider refresh.
    rig.clock.store(start + 60_000, Ordering::SeqCst);
    let (status, body) = send(
        &rig,
        post_request(
            "/api/provider-quotas/refresh",
            true,
            Some(json!({ "provider_id": "claude" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rig.probe.calls(), vec![QuotaProvider::Claude]);
    assert_eq!(
        snapshot(&body, "claude")["updated_at"],
        json!(start + 60_000)
    );
    assert_eq!(
        snapshot(&body, "claude")["refresh_allowed_at"],
        json!(start + 120_000)
    );

    // Refresh-all at the same moment refreshes only the providers whose cooldown elapsed.
    rig.probe.clear_calls();
    let (status, body) = send(
        &rig,
        post_request("/api/provider-quotas/refresh", true, Some(json!({}))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        rig.probe.calls(),
        vec![QuotaProvider::Codex, QuotaProvider::Antigravity]
    );
    assert_eq!(
        snapshot(&body, "codex")["updated_at"],
        json!(start + 60_000)
    );
    assert_eq!(
        snapshot(&body, "claude")["updated_at"],
        json!(start + 60_000)
    );
}

#[tokio::test]
async fn provider_quota_refresh_rejects_unknown_provider_id() {
    let rig = rig(HostKind::LocalEmbedded).await;
    let (status, body) = send(
        &rig,
        post_request(
            "/api/provider-quotas/refresh",
            true,
            Some(json!({ "provider_id": "nope" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], json!("validation_failed"));
    assert_eq!(body["message"], json!("unknown provider_id"));
    assert!(rig.probe.calls().is_empty());

    let (status, body) = send(
        &rig,
        post_request(
            "/api/provider-quotas/refresh",
            true,
            Some(json!({ "provider_id": 7 })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], json!("validation_failed"));
    assert!(rig.probe.calls().is_empty());
}

#[tokio::test]
async fn provider_quota_routes_answer_not_found_on_a_remote_headless_host() {
    let rig = rig(HostKind::RemoteHeadless).await;
    let (status, body) = send(&rig, get_request("/api/provider-quotas", true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["message"],
        json!("provider quotas are only available on the local host")
    );
    let (status, body) = send(
        &rig,
        post_request(
            "/api/provider-quotas/refresh",
            true,
            Some(json!({ "provider_id": "claude" })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["message"],
        json!("provider quotas are only available on the local host")
    );
    assert!(rig.probe.calls().is_empty());
}
