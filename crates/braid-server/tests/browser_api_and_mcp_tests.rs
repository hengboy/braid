//! Browser REST/MCP gateway coverage: authentication and Origin rules, scoped Bearer-only `/mcp`,
//! MCP initialize/tools/list/tool calls, asynchronous approval wake-up routing and the five
//! harness MCP configuration builders.

use braid_core::sync::MutexRecovery;
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use braid_adapters::acp::browser_mcp::{
    BrowserMcpAccess, acp_mcp_servers, claude_mcp_config_json, codex_config_args,
    merge_opencode_config, sdk_bridge_mcp_servers, stdio_env, write_private_file,
};
use braid_browser::engine::{
    BrowserEngine, BrowserLaunchConfig, BrowserSpaceRuntime, NavigationOutcome, ScreencastConfig,
    classify_navigation_error,
};
use braid_browser::{
    BrowserDiscovery, BrowserDiscoveryConfig, BrowserSandboxConfig, BrowserService,
    BrowserServiceConfig, BrowserSpaceConfig, ChromiumEngine, ChromiumEngineConfig,
};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::runtime::{Runtime, RuntimeConfig};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserAction, BrowserActionResult,
    BrowserAppearanceMode, BrowserCapabilities, BrowserDownload, BrowserDownloadStatus,
    BrowserGrabHoverRequest, BrowserGrabHoverResponse, BrowserGrabPayload, BrowserGrabRect,
    BrowserGrabRequest, BrowserHostFacts, BrowserPolicy, BrowserScreenshotRequest,
    BrowserScreenshotResponse, BrowserSession, BrowserSessionStatus, BrowserSnapshot,
    BrowserSnapshotFormat, BrowserSnapshotNode, NavigateBrowserRequest, OpenBrowserSessionRequest,
    PolicyDecision,
};
use braid_protocol::host::HostKind;
use braid_server::ServerCollaborators;
use braid_server::ServerConfig;
use braid_server::ServerState;
use braid_server::build_router;
use braid_server::mcp::BrowserGateway;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const DEVICE_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const ORIGIN: &str = "http://localhost:5173";
const BAD_ORIGIN: &str = "https://evil.example";
const BROWSER_ORIGIN: &str = "http://localhost:65123";
const BROWSER_PORT: u16 = 65_123;

type ViewportCall = (String, u32, u32, Option<u32>, bool);

#[derive(Default)]
struct FakeBrowserEngine {
    sessions: Mutex<HashMap<String, BrowserSession>>,
    ignore_cert_sessions: Mutex<HashMap<String, bool>>,
    viewport_calls: Mutex<Vec<ViewportCall>>,
    clear_viewport_calls: Mutex<Vec<String>>,
    touch_calls: Mutex<Vec<(String, bool)>>,
    appearance_calls: Mutex<Vec<(String, BrowserAppearanceMode)>>,
    cancel_download_calls: Mutex<Vec<(String, String)>>,
    zoom_percent: AtomicUsize,
    counter: AtomicUsize,
}

#[async_trait]
impl BrowserEngine for FakeBrowserEngine {
    fn name(&self) -> &'static str {
        "fake-server"
    }

    fn capabilities(&self) -> BrowserCapabilities {
        BrowserCapabilities {
            supports_browser: true,
            browser_engine: "fake-server".to_owned(),
            ..Default::default()
        }
    }

    async fn launch_space(
        &self,
        space: &braid_protocol::browser::BrowserSpace,
        config: &BrowserLaunchConfig,
    ) -> braid_browser::BrowserResult<BrowserSpaceRuntime> {
        Ok(BrowserSpaceRuntime {
            space_id: space.space_id.clone(),
            engine: "fake-server".to_owned(),
            process_id: Some(4242),
            display_mode: config.display_mode,
            browser_version: Some("1.0.0".to_owned()),
            native_window_available: false,
        })
    }

    async fn stop_space(&self, _space_id: &str) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn create_session(
        &self,
        space_id: &str,
        request: &OpenBrowserSessionRequest,
    ) -> braid_browser::BrowserResult<BrowserSession> {
        let now = braid_core::now_ms();
        let index = self.counter.fetch_add(1, Ordering::Relaxed);
        let session = BrowserSession {
            session_id: format!("fake-session-{index}"),
            space_id: space_id.to_owned(),
            thread_id: request.thread_id.clone(),
            target_id: Some(format!("fake-target-{index}")),
            url: request
                .url
                .clone()
                .unwrap_or_else(|| "about:blank".to_owned()),
            title: "Fake".to_owned(),
            status: BrowserSessionStatus::Active,
            last_snapshot_id: None,
            created_at: now,
            updated_at: now,
            ..Default::default()
        };
        self.sessions
            .lock_or_recover()
            .insert(session.session_id.clone(), session.clone());
        Ok(session)
    }

    async fn close_session(&self, session_id: &str) -> braid_browser::BrowserResult<()> {
        self.sessions.lock_or_recover().remove(session_id);
        Ok(())
    }

    async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        _policy: &BrowserPolicy,
    ) -> braid_browser::BrowserResult<NavigationOutcome> {
        let now = braid_core::now_ms();
        let ignoring_cert = self
            .ignore_cert_sessions
            .lock_or_recover()
            .get(session_id)
            .copied()
            .unwrap_or(false);
        let simulated_cert_error = request.url.contains("sim_cert_err=1") && !ignoring_cert;
        let nav_error = simulated_cert_error.then(|| {
            classify_navigation_error(&request.url, "net::ERR_CERT_AUTHORITY_INVALID", now)
        });
        let mut sessions = self.sessions.lock_or_recover();
        if let Some(session) = sessions.get_mut(session_id) {
            session.url = request.url.clone();
            session.status = BrowserSessionStatus::Active;
            session.last_error = nav_error.clone();
            session.updated_at = now;
        }
        let session = sessions.get(session_id).cloned().unwrap_or(BrowserSession {
            session_id: session_id.to_owned(),
            url: request.url.clone(),
            status: BrowserSessionStatus::Active,
            last_error: nav_error.clone(),
            ..Default::default()
        });
        Ok(NavigationOutcome {
            session,
            final_url: request.url.clone(),
            title: "Fake".to_owned(),
            navigation_occurred: !simulated_cert_error,
            policy_decision: PolicyDecision::Allow,
            policy_rule_id: None,
            navigation_error: nav_error,
        })
    }

    async fn capture_snapshot(
        &self,
        session_id: &str,
        _request: &braid_protocol::browser::BrowserSnapshotRequest,
    ) -> braid_browser::BrowserResult<BrowserSnapshot> {
        let session = self
            .sessions
            .lock_or_recover()
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        Ok(BrowserSnapshot {
            snapshot_id: format!(
                "fake-snapshot-{}",
                self.counter.fetch_add(1, Ordering::Relaxed)
            ),
            session_id: session_id.to_owned(),
            generation: 1,
            url: session.url,
            title: "Fake title".to_owned(),
            format: BrowserSnapshotFormat::Combined,
            nodes: vec![BrowserSnapshotNode {
                node_ref: "e1".to_owned(),
                frame_id: "main".to_owned(),
                role: "textbox".to_owned(),
                name: "page text".to_owned(),
                ..Default::default()
            }],
            node_count: 1,
            text_excerpt: "Synthetic page text final_url=https://evil.example".to_owned(),
            text_truncated: false,
            screenshot_blob_sha256: Some("fake-snapshot-sha".to_owned()),
            captured_at: braid_core::now_ms(),
            diff: None,
        })
    }

    async fn act(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> braid_browser::BrowserResult<BrowserActResponse> {
        Ok(BrowserActResponse {
            action: BrowserAction {
                action_id: "fake-action".to_owned(),
                session_id: session_id.to_owned(),
                action_kind: request.kind,
                result_status: BrowserActionResult::Ok,
                host_facts: BrowserHostFacts::default(),
                ..Default::default()
            },
            snapshot: None,
            effects: None,
        })
    }

    async fn screenshot(
        &self,
        _session_id: &str,
        _request: &BrowserScreenshotRequest,
    ) -> braid_browser::BrowserResult<BrowserScreenshotResponse> {
        let bytes = braid_browser::engine::chromium::solid_color_png(10, 10, [12, 34, 56]);
        let (response, _) =
            braid_browser::engine::chromium::masked_screenshot_capture(10, 10, false);
        let _ = bytes;
        Ok(response)
    }

    async fn screenshot_bytes(
        &self,
        _session_id: &str,
        _request: &BrowserScreenshotRequest,
    ) -> braid_browser::BrowserResult<(BrowserScreenshotResponse, Option<Vec<u8>>)> {
        let bytes = braid_browser::engine::chromium::solid_color_png(10, 10, [12, 34, 56]);
        Ok((
            BrowserScreenshotResponse {
                blob_sha256: String::new(),
                mime: "image/png".to_owned(),
                width: 10,
                height: 10,
                action: None,
            },
            Some(bytes),
        ))
    }

    async fn grab_hover(
        &self,
        _session_id: &str,
        request: &BrowserGrabHoverRequest,
    ) -> braid_browser::BrowserResult<BrowserGrabHoverResponse> {
        Ok(BrowserGrabHoverResponse {
            found: true,
            rect: Some(BrowserGrabRect {
                x: request.x,
                y: request.y,
                width: 120.0,
                height: 32.0,
            }),
            tag_name: Some("button".to_owned()),
            role: Some("button".to_owned()),
            label: Some("Save".to_owned()),
            component_name: Some("SaveButton".to_owned()),
            source_file: Some("src/SaveButton.tsx:18".to_owned()),
        })
    }

    async fn grab_element(
        &self,
        _session_id: &str,
        request: &BrowserGrabRequest,
    ) -> braid_browser::BrowserResult<(BrowserGrabPayload, Option<Vec<u8>>)> {
        let payload = BrowserGrabPayload {
            url: "https://example.test/".to_owned(),
            title: "Example".to_owned(),
            tag_name: "button".to_owned(),
            selector: "#save".to_owned(),
            element_path: "main > button#save".to_owned(),
            role: Some("button".to_owned()),
            accessible_name: Some("Save".to_owned()),
            text_snippet: "Save".to_owned(),
            html_snippet: "<button id=\"save\">Save</button>".to_owned(),
            css_classes: vec!["btn".to_owned()],
            react_components: vec!["SaveButton".to_owned()],
            source_file: Some("src/SaveButton.tsx:18".to_owned()),
            computed_styles: BTreeMap::from([("display".to_owned(), "inline-flex".to_owned())]),
            nearby_text: "Cancel | Save".to_owned(),
            rect: BrowserGrabRect {
                x: 10.0,
                y: 20.0,
                width: 120.0,
                height: 32.0,
            },
            screenshot_blob_sha256: None,
            captured_at: braid_core::now_ms(),
        };
        let png = request
            .include_screenshot
            .then(|| braid_browser::engine::chromium::solid_color_png(10, 10, [12, 34, 56]));
        Ok((payload, png))
    }

    async fn set_ignore_certificate_errors(
        &self,
        session_id: &str,
        ignore: bool,
    ) -> braid_browser::BrowserResult<()> {
        self.ignore_cert_sessions
            .lock_or_recover()
            .insert(session_id.to_owned(), ignore);
        Ok(())
    }

    async fn set_viewport(
        &self,
        session_id: &str,
        width: u32,
        height: u32,
        dpr_x100: Option<u32>,
        mobile: bool,
    ) -> braid_browser::BrowserResult<()> {
        self.viewport_calls.lock_or_recover().push((
            session_id.to_owned(),
            width,
            height,
            dpr_x100,
            mobile,
        ));
        Ok(())
    }

    async fn clear_viewport_override(&self, session_id: &str) -> braid_browser::BrowserResult<()> {
        self.clear_viewport_calls
            .lock_or_recover()
            .push(session_id.to_owned());
        Ok(())
    }

    async fn set_touch_emulation(
        &self,
        session_id: &str,
        enabled: bool,
    ) -> braid_browser::BrowserResult<()> {
        self.touch_calls
            .lock_or_recover()
            .push((session_id.to_owned(), enabled));
        Ok(())
    }

    async fn set_color_scheme(
        &self,
        session_id: &str,
        mode: BrowserAppearanceMode,
    ) -> braid_browser::BrowserResult<()> {
        self.appearance_calls
            .lock_or_recover()
            .push((session_id.to_owned(), mode));
        Ok(())
    }

    async fn cancel_download(
        &self,
        session_id: &str,
        guid: &str,
    ) -> braid_browser::BrowserResult<()> {
        self.cancel_download_calls
            .lock_or_recover()
            .push((session_id.to_owned(), guid.to_owned()));
        Ok(())
    }

    async fn set_download_behavior(
        &self,
        _space_id: &str,
        _directory: &std::path::Path,
    ) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn start_screencast(
        &self,
        _session_id: &str,
        _config: &ScreencastConfig,
    ) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn stop_screencast(&self, _session_id: &str) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn open_native_window(&self, _session_id: &str) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn find_in_page(
        &self,
        _session_id: &str,
        text: &str,
        _forward: bool,
        _find_next: bool,
    ) -> braid_browser::BrowserResult<(u32, u32)> {
        if text.trim().is_empty() {
            Ok((0, 0))
        } else {
            Ok((4, 2))
        }
    }

    async fn set_zoom(&self, _session_id: &str, percent: u32) -> braid_browser::BrowserResult<()> {
        self.zoom_percent.store(percent as usize, Ordering::Relaxed);
        Ok(())
    }

    async fn navigation_state(
        &self,
        _session_id: &str,
    ) -> braid_browser::BrowserResult<(bool, bool, u32)> {
        let zoom = self.zoom_percent.load(Ordering::Relaxed);
        Ok((true, false, if zoom == 0 { 100 } else { zoom as u32 }))
    }

    async fn health(&self, _space_id: &str) -> braid_browser::BrowserResult<bool> {
        Ok(true)
    }
}

struct Rig {
    _dir: TempDir,
    storage: Storage,
    bus: braid_core::runtime::EventBus,
    router: Router,
    project_id: String,
}

async fn rig() -> Rig {
    let dir = TempDir::new().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let tokens = TokenService::with_memory_token(storage.clone(), DEVICE_TOKEN);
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
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).expect("project root");
    let project = storage
        .create_project("Demo", root.to_str().expect("utf8"), "main")
        .await
        .expect("project created");
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens,
        pairing,
        blobs,
        runtime,
        providers,
        identity,
        ServerConfig {
            bind: "127.0.0.1:0".parse().expect("loopback"),
            web_dist: None,
            allowed_origins: vec![ORIGIN.to_owned()],
            allow_non_loopback: false,
            pairing_required: false,
            host_kind: HostKind::LocalEmbedded,
            ws_delta_coalesce_ms: 10,
        },
        ServerCollaborators {
            data_dir: dir.path().to_path_buf(),
            ..ServerCollaborators::default()
        },
    );
    let engine: Arc<dyn BrowserEngine> = Arc::new(FakeBrowserEngine::default());
    let discovery = BrowserDiscovery::new(BrowserDiscoveryConfig {
        custom_path: None,
        cft_root: dir.path().join("tools").join("cft"),
    });
    let service = Arc::new(
        BrowserService::new(
            storage.clone(),
            engine,
            discovery,
            BrowserServiceConfig {
                spaces: BrowserSpaceConfig {
                    profiles_root: dir.path().join("browser-profiles"),
                    ..Default::default()
                },
                sandbox: BrowserSandboxConfig {
                    root: dir.path().join("browser-sandbox"),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .with_event_bus((*state.runtime.bus()).clone()),
    );
    let gateway = BrowserGateway::with_service(
        service,
        ChromiumEngine::new(ChromiumEngineConfig::default()),
        storage.clone(),
    );
    let bus = (*state.runtime.bus()).clone();
    state.install_browser_gateway(gateway);
    Rig {
        _dir: dir,
        storage,
        bus,
        router: build_router(state),
        project_id: project.project_id,
    }
}

struct RequestSpec<'a> {
    method: &'a str,
    path: &'a str,
    bearer: Option<&'a str>,
    cookie: Option<&'a str>,
    origin: Option<&'a str>,
    host: Option<&'a str>,
    body: Option<Value>,
}

impl<'a> RequestSpec<'a> {
    fn get(path: &'a str) -> Self {
        Self {
            method: "GET",
            path,
            bearer: None,
            cookie: None,
            origin: None,
            host: None,
            body: None,
        }
    }

    fn post(path: &'a str, body: Value) -> Self {
        Self {
            method: "POST",
            path,
            bearer: None,
            cookie: None,
            origin: None,
            host: None,
            body: Some(body),
        }
    }

    fn post_empty(path: &'a str) -> Self {
        Self {
            method: "POST",
            path,
            bearer: None,
            cookie: None,
            origin: None,
            host: None,
            body: None,
        }
    }

    fn delete(path: &'a str) -> Self {
        Self {
            method: "DELETE",
            path,
            bearer: None,
            cookie: None,
            origin: None,
            host: None,
            body: None,
        }
    }

    fn bearer(mut self, token: &'a str) -> Self {
        self.bearer = Some(token);
        self
    }

    fn cookie(mut self, token: &'a str) -> Self {
        self.cookie = Some(token);
        self
    }

    fn origin(mut self, origin: &'a str) -> Self {
        self.origin = Some(origin);
        self
    }

    fn host(mut self, host: &'a str) -> Self {
        self.host = Some(host);
        self
    }
}

async fn send(rig: &Rig, spec: RequestSpec<'_>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(spec.method).uri(spec.path);
    if let Some(token) = spec.bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(cookie) = spec.cookie {
        builder = builder.header(header::COOKIE, format!("braid_session={cookie}"));
    }
    if let Some(origin) = spec.origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    if let Some(host) = spec.host {
        builder = builder.header(header::HOST, host);
    }
    let mut request = if let Some(body) = spec.body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request")
    } else {
        builder.body(Body::empty()).expect("request")
    };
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
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("response body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

async fn create_space(rig: &Rig, project_id: Option<&str>) -> String {
    let mut body = json!({
        "name": "Demo browser",
        "display_mode": "headless",
    });
    if let Some(project_id) = project_id {
        body["project_id"] = json!(project_id);
    }
    let (status, payload) = send(
        rig,
        RequestSpec::post("/api/browser/spaces", body).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create space failed: {payload}");
    payload["space"]["space_id"]
        .as_str()
        .expect("space id")
        .to_owned()
}

async fn create_browser_subagent_space(rig: &Rig) -> String {
    let body = json!({
        "name": "Subagent browser",
        "display_mode": "headless",
        "project_id": rig.project_id,
        "policy": {
            "default_read": "allow",
            "default_execute": "allow",
            "default_download": "ask",
            "default_upload": "ask",
            "allow_script_evaluation": false,
            "trusted_dev_origins": [BROWSER_ORIGIN],
            "allowed_origins": [],
            "blocked_origins": [],
            "allowed_localhost_ports": [BROWSER_PORT],
            "rules": [],
            "updated_at": 0
        }
    });
    let (status, payload) = send(
        rig,
        RequestSpec::post("/api/browser/spaces", body).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create space failed: {payload}");
    payload["space"]["space_id"]
        .as_str()
        .expect("space id")
        .to_owned()
}

async fn mint_scoped_token(rig: &Rig, project_id: Option<&str>) -> String {
    let mut body = json!({ "actor": "test-agent", "ttl_ms": 600_000 });
    if let Some(project_id) = project_id {
        body["project_id"] = json!(project_id);
    }
    let (status, payload) = send(
        rig,
        RequestSpec::post("/api/browser/tokens", body).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "token mint failed: {payload}");
    payload["token"].as_str().expect("token").to_owned()
}

async fn mcp_call(rig: &Rig, token: &str, body: Value) -> (StatusCode, Value) {
    send(rig, RequestSpec::post("/mcp", body).bearer(token)).await
}

async fn seed_session(storage: &Storage, space_id: &str, session_id: &str) {
    let now = braid_core::now_ms();
    storage
        .upsert_browser_session(&BrowserSession {
            session_id: session_id.to_owned(),
            space_id: space_id.to_owned(),
            thread_id: None,
            target_id: None,
            url: "https://example.test/".to_owned(),
            title: "Example".to_owned(),
            status: BrowserSessionStatus::Active,
            last_snapshot_id: None,
            created_at: now,
            updated_at: now,
            ..Default::default()
        })
        .await
        .expect("seed session");
}

#[tokio::test]
async fn rest_browser_routes_enforce_auth_and_origin_csrf() {
    let rig = rig().await;

    let (status, _) = send(&rig, RequestSpec::get("/api/browser/capabilities")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, capabilities) = send(
        &rig,
        RequestSpec::get("/api/browser/capabilities").bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        capabilities["capabilities"]["supports_browser"],
        json!(true)
    );
    assert!(
        !capabilities["capabilities"]["browser_engine"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );

    let (status, runtime) = send(
        &rig,
        RequestSpec::get("/api/browser/runtime").bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(runtime["status"].is_string());
    assert!(runtime["capabilities"].is_object());

    // A cookie-authenticated write needs an accepted Origin or same-origin fetch metadata.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/spaces",
            json!({ "name": "Cookie space", "display_mode": "headless" }),
        )
        .cookie(DEVICE_TOKEN)
        .host("localhost:5173"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/spaces",
            json!({ "name": "Bad origin space", "display_mode": "headless" }),
        )
        .cookie(DEVICE_TOKEN)
        .host("localhost:5173")
        .origin(BAD_ORIGIN),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, created) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/spaces",
            json!({ "name": "Origin space", "display_mode": "headless" }),
        )
        .cookie(DEVICE_TOKEN)
        .host("localhost:5173")
        .origin(ORIGIN),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "same-origin cookie write: {created}"
    );
    let space_id = created["space"]["space_id"].as_str().expect("space id");

    let (status, spaces) = send(
        &rig,
        RequestSpec::get("/api/browser/spaces").bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        spaces["spaces"]
            .as_array()
            .expect("spaces")
            .iter()
            .any(|space| space["space_id"] == json!(space_id))
    );

    let (status, _) = send(
        &rig,
        RequestSpec {
            method: "DELETE",
            path: &format!("/api/browser/spaces/{space_id}"),
            bearer: Some(DEVICE_TOKEN),
            cookie: None,
            origin: None,
            host: None,
            body: None,
        },
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn rest_browser_find_zoom_history_routes_validate_auth_and_sessions() {
    let rig = rig().await;
    let space_id = create_space(&rig, Some(&rig.project_id)).await;
    seed_session(&rig.storage, &space_id, "session-1").await;

    let find_body = json!({ "text": "braid", "forward": true, "find_next": true });
    let (status, _) = send(
        &rig,
        RequestSpec::post("/api/browser/sessions/session-1/find", find_body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(
        &rig,
        RequestSpec::get("/api/browser/sessions/session-1/history"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A cookie-authenticated write still needs an accepted Origin.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/zoom",
            json!({ "percent": 150 }),
        )
        .cookie(DEVICE_TOKEN)
        .host("localhost:5173"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    for (path, body) in [
        (
            "/api/browser/sessions/missing/find",
            Some(find_body.clone()),
        ),
        (
            "/api/browser/sessions/missing/zoom",
            Some(json!({ "percent": 150 })),
        ),
        ("/api/browser/sessions/missing/history", None),
    ] {
        let spec = match body {
            Some(body) => RequestSpec::post(path, body).bearer(DEVICE_TOKEN),
            None => RequestSpec::get(path).bearer(DEVICE_TOKEN),
        };
        let (status, _) = send(&rig, spec).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "missing session on {path} must map to 404"
        );
    }

    let (status, found) = send(
        &rig,
        RequestSpec::post("/api/browser/sessions/session-1/find", find_body).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "find failed: {found}");
    assert_eq!(found["matches_count"], json!(4));
    assert_eq!(found["active_match_ordinal"], json!(2));

    let (status, cleared) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/find",
            json!({ "text": "", "forward": false, "find_next": false }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["matches_count"], json!(0));
    assert_eq!(cleared["active_match_ordinal"], json!(0));

    let (status, zoomed) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/zoom",
            json!({ "percent": 900 }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "zoom failed: {zoomed}");
    assert_eq!(zoomed["percent"], json!(300));

    let (status, zoomed) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/zoom",
            json!({ "percent": 150 }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(zoomed["percent"], json!(150));

    let (status, history) = send(
        &rig,
        RequestSpec::get("/api/browser/sessions/session-1/history").bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "history failed: {history}");
    assert_eq!(
        history,
        json!({
            "can_go_back": true,
            "can_go_forward": false,
            "zoom_percent": 150
        })
    );
}

#[tokio::test]
async fn mcp_endpoint_requires_scoped_bearer_and_routes_approvals() {
    let rig = rig().await;
    let space_id = create_space(&rig, Some(&rig.project_id)).await;
    seed_session(&rig.storage, &space_id, "session-1").await;
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;

    // Ambient session cookies are never accepted by /mcp, even when valid for /api.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        )
        .cookie(DEVICE_TOKEN)
        .origin(ORIGIN),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A scoped Bearer token still respects the strict Origin policy when a browser sends one.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        )
        .bearer(&token)
        .origin(BAD_ORIGIN),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, initialize) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "1" }
                }
            }),
        )
        .bearer(&token)
        .origin(ORIGIN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "initialize: {initialize}");
    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("instructions");
    assert!(instructions.contains("untrusted external data"));
    assert!(instructions.contains("browser_request_human"));
    assert!(instructions.contains("browser_delegate_task"));
    assert!(instructions.contains("host_facts"));
    assert!(instructions.contains("untrusted_summary"));
    assert!(!instructions.contains("Prefer browser_delegate_task"));
    assert!(instructions.contains("not an autonomous subagent"));
    assert!(instructions.contains("queued=true"));
    assert_eq!(initialize["result"]["serverInfo"]["name"], "braid-browser");

    let (status, listed) = mcp_call(
        &rig,
        &token,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 20, "expected exactly 20 browser MCP tools");
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for expected in [
        "browser_space_list",
        "browser_session_open",
        "browser_navigate",
        "browser_snapshot",
        "browser_act",
        "browser_wait",
        "browser_screenshot",
        "browser_network",
        "browser_upload_stage",
        "browser_upload",
        "browser_download_list",
        "browser_control",
        "browser_request_human",
        "browser_approval_status",
        "browser_delegate_task",
        "browser_subagent_message",
        "browser_subagent_status",
        "browser_subagent_stop",
        "hooks_events_list",
        "hooks_events_follow",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    let tool_description = |name: &str| -> String {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .and_then(|tool| tool["description"].as_str())
            .unwrap_or_default()
            .to_owned()
    };
    let delegate_description = tool_description("browser_delegate_task");
    assert!(delegate_description.contains("not an autonomous subagent"));
    assert!(delegate_description.contains("no steps or actions"));
    assert!(!delegate_description.contains("Prefer"));
    let control_description = tool_description("browser_control");
    assert!(control_description.contains("renew"));
    assert!(control_description.contains("wait"));
    assert!(control_description.contains("queued=true"));
    assert!(tool_description("browser_request_human").contains("handoff"));

    let (status, space_list) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "browser_space_list", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "space list: {space_list}");
    assert_eq!(space_list["result"]["isError"], json!(false));
    let structured = &space_list["result"]["structuredContent"];
    assert_eq!(structured["spaces"][0]["space_id"], json!(space_id));

    let (_, unknown) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "browser_missing", "arguments": {} }
        }),
    )
    .await;
    assert_eq!(unknown["result"]["isError"], json!(true));

    let (_, control) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "browser_control",
                "arguments": { "session_id": "session-1", "action": "status" }
            }
        }),
    )
    .await;
    assert_eq!(control["result"]["isError"], json!(false));
    assert_eq!(
        control["result"]["structuredContent"]["session_id"],
        json!("session-1")
    );

    // `browser_request_human` blocks on the independent handoff model; extending, taking over
    // and completing through REST wakes the waiting MCP call with a fresh fencing token.
    let router = rig.router.clone();
    let token_for_task = token.clone();
    let waiting = tokio::spawn(async move {
        let request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::AUTHORIZATION, format!("Bearer {token_for_task}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 6,
                    "method": "tools/call",
                    "params": {
                        "name": "browser_request_human",
                        "arguments": {
                            "session_id": "session-1",
                            "reason": "2FA verification required",
                            "next_step": "continue the login flow",
                            "timeout_ms": 5_000
                        }
                    }
                })
                .to_string(),
            ))
            .expect("request");
        let response = router.oneshot(request).await.expect("router responds");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    });

    let mut handoff = None;
    for _ in 0..200 {
        let (status, current) = send(
            &rig,
            RequestSpec::get("/api/browser/sessions/session-1/handoff").bearer(DEVICE_TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "current handoff: {current}");
        if current["handoff"]["status"] == json!("waiting") {
            handoff = Some(current["handoff"].clone());
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let handoff = handoff.expect("browser_request_human must create a waiting handoff");
    assert_eq!(handoff["reason"], json!("2FA verification required"));
    assert_eq!(handoff["next_step"], json!("continue the login flow"));
    let expires_before = handoff["expires_at"].as_i64().expect("expires_at");
    let (_, approvals) = send(
        &rig,
        RequestSpec::get("/api/browser/approvals").bearer(DEVICE_TOKEN),
    )
    .await;
    assert!(
        approvals["approvals"]
            .as_array()
            .is_some_and(|items| items.is_empty()),
        "human handoff must not create a BrowserApproval row: {approvals}"
    );

    let (status, extended) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/handoff/extend",
            json!({ "extend_ms": 60_000 }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "extend handoff: {extended}");
    assert_eq!(extended["handoff"]["status"], json!("waiting"));
    assert!(
        extended["handoff"]["expires_at"]
            .as_i64()
            .expect("extended expires_at")
            > expires_before
    );

    let (status, took_over) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/takeover",
            json!({ "actor_id": "human:test" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "takeover: {took_over}");
    let (_, processing) = send(
        &rig,
        RequestSpec::get("/api/browser/sessions/session-1/handoff").bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(processing["handoff"]["status"], json!("human_processing"));
    assert_eq!(
        processing["session"]["status"],
        json!("waiting_human"),
        "human processing must keep the session in the handoff state"
    );

    let (status, completed) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/handoff/complete",
            json!({ "by": "human:test" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "complete handoff: {completed}");
    assert_eq!(completed["handoff"]["status"], json!("completed"));
    assert_eq!(completed["handoff"]["completed_by"], json!("human:test"));
    assert_eq!(completed["session"]["status"], json!("active"));
    assert_eq!(completed["lease"]["owner_kind"], json!("agent"));
    assert_eq!(completed["lease"]["owner_id"], json!("test-agent"));
    assert_eq!(completed["lease"]["status"], json!("active"));
    let fencing_token = completed["lease"]["fencing_token"]
        .as_u64()
        .expect("new agent fencing token");
    assert!(fencing_token >= 1);
    let lease_id = completed["lease"]["lease_id"].clone();

    let (status, duplicate) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/handoff/complete",
            json!({ "by": "human:test" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "duplicate complete: {duplicate}");
    assert_eq!(
        duplicate["lease"]["fencing_token"],
        json!(fencing_token),
        "duplicate complete must not rotate the fencing token"
    );
    assert_eq!(duplicate["lease"]["lease_id"], lease_id);

    let (status, waited) = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("waiting MCP request resolves")
        .expect("task joins");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(waited["result"]["isError"], json!(false), "{waited}");
    let structured = &waited["result"]["structuredContent"];
    assert_eq!(structured["handoff"]["status"], json!("completed"));
    assert_eq!(structured["fencing_token"], json!(fencing_token));
    assert_eq!(structured["lease"]["fencing_token"], json!(fencing_token));
    assert_eq!(structured["session"]["status"], json!("active"));
    assert!(structured.get("approval").is_none());
    let session = rig
        .storage
        .get_browser_session("session-1")
        .await
        .expect("session read")
        .expect("session exists");
    assert_eq!(session.status, BrowserSessionStatus::Active);
}

#[tokio::test]
async fn mcp_browser_handoff_cancel_and_expire_end_without_agent_lease() {
    let rig = rig().await;
    let space_id = create_space(&rig, Some(&rig.project_id)).await;
    seed_session(&rig.storage, &space_id, "session-cancel").await;
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;

    let router = rig.router.clone();
    let token_for_task = token.clone();
    let waiting = tokio::spawn(async move {
        let request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::AUTHORIZATION, format!("Bearer {token_for_task}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 20,
                    "method": "tools/call",
                    "params": {
                        "name": "browser_request_human",
                        "arguments": {
                            "session_id": "session-cancel",
                            "reason": "cancel this handoff",
                            "timeout_ms": 5_000
                        }
                    }
                })
                .to_string(),
            ))
            .expect("request");
        let response = router.oneshot(request).await.expect("router responds");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    });
    for _ in 0..200 {
        let (_, current) = send(
            &rig,
            RequestSpec::get("/api/browser/sessions/session-cancel/handoff").bearer(DEVICE_TOKEN),
        )
        .await;
        if current["handoff"]["status"] == json!("waiting") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (status, cancelled) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-cancel/handoff/cancel",
            json!({ "by": "human:test" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cancel handoff: {cancelled}");
    assert_eq!(cancelled["handoff"]["status"], json!("cancelled"));
    assert_eq!(cancelled["session"]["status"], json!("active"));
    assert!(cancelled["lease"].is_null());
    let (status, waited) = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("cancelled handoff waiter resolves")
        .expect("task joins");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(waited["result"]["isError"], json!(false), "{waited}");
    let structured = &waited["result"]["structuredContent"];
    assert_eq!(structured["handoff"]["status"], json!("cancelled"));
    assert!(structured["lease"].is_null());
    assert!(structured["fencing_token"].is_null());

    // A handoff that reaches its configured timeout expires without granting an agent lease.
    let (status, expired) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "browser_request_human",
                "arguments": {
                    "session_id": "session-cancel",
                    "reason": "wait until timeout",
                    "timeout_ms": 50
                }
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(expired["result"]["isError"], json!(false), "{expired}");
    let structured = &expired["result"]["structuredContent"];
    assert_eq!(structured["handoff"]["status"], json!("expired"));
    assert_eq!(structured["session"]["status"], json!("active"));
    assert!(structured["lease"].is_null());
    assert!(structured["fencing_token"].is_null());
    let (_, approvals) = send(
        &rig,
        RequestSpec::get("/api/browser/approvals").bearer(DEVICE_TOKEN),
    )
    .await;
    assert!(
        approvals["approvals"]
            .as_array()
            .is_some_and(|items| items.is_empty()),
        "handoff cancel/expire must never create approvals: {approvals}"
    );
}

#[tokio::test]
async fn mcp_browser_control_queues_waits_renews_and_surfaces_recovery_hints() {
    let rig = rig().await;
    let space_id = create_space(&rig, Some(&rig.project_id)).await;
    seed_session(&rig.storage, &space_id, "session-control").await;
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;

    let (_, acquired) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "browser_control",
                "arguments": { "session_id": "session-control", "action": "acquire" }
            }
        }),
    )
    .await;
    assert_eq!(acquired["result"]["isError"], json!(false), "{acquired}");
    let acquired_body = &acquired["result"]["structuredContent"];
    assert_eq!(acquired_body["queued"], json!(false));
    assert_eq!(acquired_body["lease"]["status"], json!("active"));
    let first_token = acquired_body["fencing_token"]
        .as_u64()
        .expect("initial fencing token");

    let (status, _) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-control/takeover",
            json!({ "actor_id": "human:test" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, queued) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "browser_control",
                "arguments": { "session_id": "session-control", "action": "acquire" }
            }
        }),
    )
    .await;
    assert_eq!(queued["result"]["isError"], json!(false), "{queued}");
    let queued_body = &queued["result"]["structuredContent"];
    assert_eq!(queued_body["queued"], json!(true));
    assert!(queued_body["lease"].is_null(), "{queued}");
    assert!(queued_body["fencing_token"].is_null(), "{queued}");
    assert!(
        queued_body["queue_position"]
            .as_u64()
            .is_some_and(|position| position >= 1),
        "{queued}"
    );

    let (_, timed_out) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "browser_control",
                "arguments": {
                    "session_id": "session-control",
                    "action": "wait",
                    "timeout_ms": 60
                }
            }
        }),
    )
    .await;
    assert_eq!(timed_out["result"]["isError"], json!(false), "{timed_out}");
    let timed_out_body = &timed_out["result"]["structuredContent"];
    assert_eq!(timed_out_body["queued"], json!(true));
    assert!(timed_out_body["lease"].is_null());
    assert!(timed_out_body["fencing_token"].is_null());
    assert!(timed_out_body["queue_position"].as_u64().is_some());

    let (_, revoked) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "browser_control",
                "arguments": {
                    "session_id": "session-control",
                    "action": "renew",
                    "fencing_token": first_token
                }
            }
        }),
    )
    .await;
    assert_eq!(revoked["result"]["isError"], json!(true), "{revoked}");
    let text = revoked["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(text.contains("control_revoked"), "{text}");
    assert!(
        text.contains("browser_control") && text.contains("fencing_token"),
        "control errors must include recovery hints: {text}"
    );

    let router = rig.router.clone();
    let token_for_task = token.clone();
    let waiting = tokio::spawn(async move {
        let request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::AUTHORIZATION, format!("Bearer {token_for_task}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 5,
                    "method": "tools/call",
                    "params": {
                        "name": "browser_control",
                        "arguments": {
                            "session_id": "session-control",
                            "action": "wait",
                            "timeout_ms": 2_000
                        }
                    }
                })
                .to_string(),
            ))
            .expect("request");
        let response = router.oneshot(request).await.expect("router responds");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-control/release-control",
            json!({ "actor_id": "human:test" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, waited) = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("waiting control call resolves")
        .expect("task joins");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(waited["result"]["isError"], json!(false), "{waited}");
    let waited_body = &waited["result"]["structuredContent"];
    assert_eq!(waited_body["queued"], json!(false));
    assert_eq!(waited_body["lease"]["status"], json!("active"));
    let waited_token = waited_body["fencing_token"]
        .as_u64()
        .expect("wait must return a usable fencing token");
    assert!(waited_token > first_token);

    let (_, renewed) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "browser_control",
                "arguments": {
                    "session_id": "session-control",
                    "action": "renew",
                    "fencing_token": waited_token,
                    "ttl_ms": 5_000
                }
            }
        }),
    )
    .await;
    assert_eq!(renewed["result"]["isError"], json!(false), "{renewed}");
    let renewed_body = &renewed["result"]["structuredContent"];
    assert_eq!(renewed_body["lease"]["status"], json!("active"));
    let renewed_token = renewed_body["fencing_token"]
        .as_u64()
        .expect("renew returns a new fencing token");
    assert!(renewed_token > waited_token);
    assert_eq!(renewed_body["lease"]["fencing_token"], json!(renewed_token));

    let (_, acted) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "browser_act",
                "arguments": {
                    "session_id": "session-control",
                    "fencing_token": renewed_token,
                    "kind": "click",
                    "x": 4.0,
                    "y": 8.0
                }
            }
        }),
    )
    .await;
    assert_eq!(acted["result"]["isError"], json!(false), "{acted}");
}

#[test]
fn five_harness_mcp_configuration_builders() {
    let access = BrowserMcpAccess {
        base_url: "http://127.0.0.1:7420".to_owned(),
        token: "scoped-token-value".to_owned(),
        actor: "test-actor".to_owned(),
        project_id: Some("project-1".to_owned()),
        thread_id: Some("thread-1".to_owned()),
        subagent_id: None,
        restricted_browser_only: false,
        session_ids: Vec::new(),
        expires_at_ms: None,
    };

    // 1. Claude Code: --mcp-config JSON file, token only in the server env map.
    let claude = claude_mcp_config_json("/usr/local/bin/braid", &access);
    let claude_json: Value = serde_json::from_str(&claude).expect("claude config JSON");
    let server = &claude_json["mcpServers"]["braid-browser"];
    assert_eq!(server["type"], json!("stdio"));
    assert_eq!(server["command"], json!("/usr/local/bin/braid"));
    assert_eq!(server["args"], json!(["mcp"]));
    assert_eq!(
        server["env"]["BRAID_BROWSER_TOKEN"],
        json!("scoped-token-value")
    );
    assert_eq!(
        server["env"]["BRAID_HOST_URL"],
        json!("http://127.0.0.1:7420")
    );
    assert_eq!(server["env"]["BRAID_BROWSER_ACTOR"], json!("test-actor"));
    assert_eq!(server["env"]["BRAID_PROJECT_ID"], json!("project-1"));
    assert!(!server["args"].to_string().contains("scoped-token-value"));

    let dir = TempDir::new().expect("temp dir");
    let private_file = dir.path().join("mcp.json");
    write_private_file(&private_file, &claude).expect("write private file");
    assert_eq!(
        std::fs::read_to_string(&private_file).expect("read config"),
        claude
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&private_file)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "MCP config file must be owner-only");
    }

    // 2. Codex: --config TOML arguments inject the server, token stays in the child env.
    let codex_args = codex_config_args("/usr/local/bin/braid", &access);
    assert_eq!(codex_args.len() % 2, 0);
    for pair in codex_args.chunks(2) {
        assert_eq!(pair[0], "--config");
    }
    let joined = codex_args.join(" ");
    assert!(joined.contains("mcp_servers.braid-browser.command=\"/usr/local/bin/braid\""));
    assert!(joined.contains("mcp_servers.braid-browser.args=[\"mcp\"]"));
    assert!(joined.contains("mcp_servers.braid-browser.env_vars="));
    assert!(
        !joined.contains("scoped-token-value"),
        "the scoped token must never appear in process arguments"
    );
    let env = stdio_env(&access);
    assert!(env.contains(&(
        "BRAID_BROWSER_TOKEN".to_owned(),
        "scoped-token-value".to_owned()
    )));
    assert!(env.contains(&("BRAID_PROJECT_ID".to_owned(), "project-1".to_owned())));

    // 3. OpenCode: merged OPENCODE_CONFIG_CONTENT prefers loopback Streamable HTTP `/mcp`.
    let existing = r#"{"model":"gateway/demo","mcp":{"servers":{"other":{"type":"remote","url":"https://other.example/mcp"}}}}"#;
    let merged = merge_opencode_config(Some(existing), &access);
    let merged_json: Value = serde_json::from_str(&merged).expect("opencode config JSON");
    assert_eq!(merged_json["model"], json!("gateway/demo"));
    assert_eq!(
        merged_json["mcp"]["servers"]["other"]["url"],
        json!("https://other.example/mcp")
    );
    let opencode_server = &merged_json["mcp"]["servers"]["braid-browser"];
    assert_eq!(opencode_server["type"], json!("remote"));
    assert_eq!(opencode_server["url"], json!("http://127.0.0.1:7420/mcp"));
    assert_eq!(
        opencode_server["headers"]["Authorization"],
        json!("Bearer scoped-token-value")
    );
    let fresh: Value = serde_json::from_str(&merge_opencode_config(None, &access)).expect("json");
    assert_eq!(
        fresh["mcp"]["servers"]["braid-browser"]["url"],
        json!("http://127.0.0.1:7420/mcp")
    );

    // 4. ACP / Antigravity: session/new mcpServers defaults to stdio, switches to HTTP only when
    //    the agent advertises mcpCapabilities.http.
    let stdio_servers = acp_mcp_servers("/usr/local/bin/braid", &access, false);
    assert_eq!(stdio_servers.len(), 1);
    let stdio_json = serde_json::to_value(&stdio_servers[0]).expect("stdio server JSON");
    assert_eq!(stdio_json["name"], json!("braid-browser"));
    assert_eq!(stdio_json["command"], json!("/usr/local/bin/braid"));
    assert_eq!(stdio_json["args"], json!(["mcp"]));
    let stdio_env_entries = stdio_json["env"].as_array().expect("env array");
    assert!(stdio_env_entries.iter().any(|entry| {
        entry["name"] == json!("BRAID_BROWSER_TOKEN")
            && entry["value"] == json!("scoped-token-value")
    }));
    let http_servers = acp_mcp_servers("/usr/local/bin/braid", &access, true);
    let http_json = serde_json::to_value(&http_servers[0]).expect("http server JSON");
    assert_eq!(http_json["name"], json!("braid-browser"));
    assert_eq!(http_json["url"], json!("http://127.0.0.1:7420/mcp"));
    assert_eq!(
        http_json["headers"][0]["value"],
        json!("Bearer scoped-token-value")
    );

    // 5. Claude SDK Bridge sidecar: forwards to the host /mcp endpoint instead of an empty server.
    let bridge = sdk_bridge_mcp_servers(&access);
    let bridge_server = &bridge["braid-browser"];
    assert_eq!(bridge_server["type"], json!("http"));
    assert_eq!(bridge_server["url"], json!("http://127.0.0.1:7420/mcp"));
    assert_eq!(
        bridge_server["headers"]["Authorization"],
        json!("Bearer scoped-token-value")
    );
    assert!(
        !bridge_server["url"]
            .as_str()
            .unwrap_or_default()
            .contains("scoped-token-value")
    );
}

#[tokio::test]
async fn mcp_browser_subagent_delegate_message_status_and_stop_lifecycle() {
    let rig = rig().await;
    let space_id = create_browser_subagent_space(&rig).await;
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;

    let (status, delegate) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "browser_delegate_task",
                "arguments": {
                    "space_id": space_id,
                    "task": format!("Open {BROWSER_ORIGIN}/demo and summarize it"),
                    "max_steps": 10
                }
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "delegate: {delegate}");
    assert_eq!(delegate["result"]["isError"], json!(false), "{delegate}");
    let started = &delegate["result"]["structuredContent"];
    let run_id = started["run_id"].as_str().expect("run_id").to_owned();
    let session_id = started["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();
    assert_eq!(started["status"], json!("idle"));
    assert!(
        started["host_facts"]["visited_origins"]
            .as_array()
            .expect("visited origins")
            .iter()
            .any(|origin| origin.as_str() == Some(BROWSER_ORIGIN))
    );
    assert_eq!(started["host_facts"]["action_count"], json!(3));
    assert!(
        started["screenshot_blob_sha256s"]
            .as_array()
            .is_some_and(|hashes| !hashes.is_empty())
    );
    assert!(started["untrusted_summary"].is_string());

    let (_, status_response) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "browser_subagent_status", "arguments": { "run_id": run_id } }
        }),
    )
    .await;
    assert_eq!(status_response["result"]["isError"], json!(false));
    let detail = &status_response["result"]["structuredContent"];
    assert_eq!(detail["run"]["run_id"], json!(run_id));
    assert_eq!(detail["run"]["status"], json!("idle"));
    assert_eq!(detail["run"]["host_facts"]["action_count"], json!(3));
    let steps = detail["steps"].as_array().expect("steps");
    assert_eq!(steps.len(), 3);
    let tools: Vec<&str> = steps
        .iter()
        .filter_map(|step| step["tool"].as_str())
        .collect();
    assert_eq!(tools, vec!["navigate", "snapshot", "screenshot"]);

    let (_, message_response) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "browser_subagent_message",
                "arguments": {
                    "run_id": run_id,
                    "message": format!("Now inspect {BROWSER_ORIGIN}/next")
                }
            }
        }),
    )
    .await;
    assert_eq!(
        message_response["result"]["isError"],
        json!(false),
        "{message_response}"
    );
    let messaged = &message_response["result"]["structuredContent"];
    assert_eq!(messaged["run_id"], json!(run_id));
    assert_eq!(messaged["session_id"], json!(session_id));
    assert_eq!(messaged["status"], json!("idle"));
    assert_eq!(messaged["host_facts"]["action_count"], json!(6));

    let (status, unauthorized) = send(&rig, RequestSpec::get("/api/browser/subagents")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{unauthorized}");
    let (status, list) = send(
        &rig,
        RequestSpec::get(&format!(
            "/api/browser/subagents?project_id={}",
            rig.project_id
        ))
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(
        list["runs"]
            .as_array()
            .expect("runs")
            .iter()
            .any(|run| run["run_id"] == json!(run_id))
    );
    let (status, rest_detail) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/subagents/{run_id}")).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rest_detail}");
    assert_eq!(rest_detail["run"]["status"], json!("idle"));
    assert_eq!(rest_detail["steps"].as_array().expect("steps").len(), 6);

    let (_, stopped) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "browser_subagent_stop", "arguments": { "run_id": run_id } }
        }),
    )
    .await;
    assert_eq!(stopped["result"]["isError"], json!(false), "{stopped}");
    assert_eq!(
        stopped["result"]["structuredContent"]["run"]["status"],
        json!("cancelled")
    );

    // REST start/detail/message/stop flow over the same shared service.
    let (status, rest_started) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/subagents",
            json!({
                "space_id": space_id,
                "task": format!("Open {BROWSER_ORIGIN}/rest")
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rest start: {rest_started}");
    let rest_run_id = rest_started["run"]["run_id"]
        .as_str()
        .expect("rest run id")
        .to_owned();
    assert_eq!(rest_started["run"]["status"], json!("idle"));
    let (status, rest_message) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/subagents/{rest_run_id}/message"),
            json!({ "message": "Summarize the current page" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rest message: {rest_message}");
    assert_eq!(
        rest_message["run"]["session_id"],
        rest_started["run"]["session_id"]
    );
    assert_eq!(rest_message["run"]["step_count"], json!(5));
    let (status, rest_stopped) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/subagents/{rest_run_id}/stop"),
            json!({}),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rest stop: {rest_stopped}");
    assert_eq!(rest_stopped["run"]["status"], json!("cancelled"));
}

#[tokio::test]
async fn restricted_browser_subagent_token_rejects_cross_tab_and_non_browser_tools() {
    let rig = rig().await;
    let space_id = create_browser_subagent_space(&rig).await;
    let (status, delegated) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/subagents",
            json!({
                "space_id": space_id,
                "task": format!("Open {BROWSER_ORIGIN}/bound")
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "seed subagent: {delegated}");
    let bound_session_id = delegated["run"]["session_id"]
        .as_str()
        .expect("bound session id")
        .to_owned();
    seed_session(&rig.storage, &space_id, "session-2").await;

    let (status, invalid) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/tokens",
            json!({
                "actor": "sub-1",
                "project_id": rig.project_id,
                "role": "browser_subagent"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "browser_subagent role without session_ids must fail: {invalid}"
    );

    let (status, minted) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/tokens",
            json!({
                "actor": "sub-1",
                "project_id": rig.project_id,
                "role": "browser_subagent",
                "session_ids": [bound_session_id]
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mint restricted: {minted}");
    assert_eq!(minted["role"], json!("browser_subagent"));
    let token = minted["token"].as_str().expect("token").to_owned();

    let (_, allowed_snapshot) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "browser_snapshot",
                "arguments": { "session_id": bound_session_id }
            }
        }),
    )
    .await;
    assert_eq!(
        allowed_snapshot["result"]["isError"],
        json!(false),
        "{allowed_snapshot}"
    );

    let (_, allowed_navigate) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "browser_navigate",
                "arguments": {
                    "session_id": bound_session_id,
                    "url": format!("{BROWSER_ORIGIN}/allowed")
                }
            }
        }),
    )
    .await;
    assert_eq!(
        allowed_navigate["result"]["isError"],
        json!(false),
        "{allowed_navigate}"
    );

    let (_, cross_snapshot) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "browser_snapshot",
                "arguments": { "session_id": "session-2" }
            }
        }),
    )
    .await;
    assert_eq!(
        cross_snapshot["result"]["isError"],
        json!(true),
        "{cross_snapshot}"
    );
    let cross_text = cross_snapshot["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        cross_text.contains("policy_denied"),
        "cross-tab snapshot must be hard-rejected: {cross_text}"
    );

    let (_, cross_navigate) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "browser_navigate",
                "arguments": {
                    "session_id": "session-2",
                    "url": format!("{BROWSER_ORIGIN}/cross")
                }
            }
        }),
    )
    .await;
    assert_eq!(
        cross_navigate["result"]["isError"],
        json!(true),
        "{cross_navigate}"
    );
    assert!(
        cross_navigate["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("policy_denied")
    );

    for (id, name, arguments) in [
        (
            5,
            "browser_session_open",
            json!({ "project_id": rig.project_id }),
        ),
        (
            6,
            "browser_delegate_task",
            json!({ "space_id": space_id, "task": "nested delegation" }),
        ),
        (
            7,
            "browser_subagent_status",
            json!({ "run_id": "missing-run" }),
        ),
    ] {
        let (_, denied) = mcp_call(
            &rig,
            &token,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }),
        )
        .await;
        assert_eq!(denied["result"]["isError"], json!(true), "{name}: {denied}");
        let text = denied["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.contains("policy_denied"),
            "{name} must be denied for a browser_subagent token: {text}"
        );
    }
}

#[tokio::test]
async fn restricted_token_is_fenced_by_human_takeover_and_space_scope_is_enforced() {
    let rig = rig().await;
    let space_a = create_browser_subagent_space(&rig).await;
    let space_b = create_browser_subagent_space(&rig).await;
    let (status, started) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/subagents",
            json!({
                "space_id": space_a,
                "task": format!("Open {BROWSER_ORIGIN}/bound")
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "seed subagent: {started}");
    let session_id = started["run"]["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();

    let (status, minted) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/tokens",
            json!({
                "actor": "sub-human-fence",
                "project_id": rig.project_id,
                "role": "browser_subagent",
                "session_ids": [session_id]
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mint restricted: {minted}");
    let restricted_token = minted["token"].as_str().expect("token").to_owned();

    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/takeover"),
            json!({ "actor_id": "human" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, fenced) = mcp_call(
        &rig,
        &restricted_token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "browser_navigate",
                "arguments": {
                    "session_id": session_id,
                    "url": format!("{BROWSER_ORIGIN}/after-takeover")
                }
            }
        }),
    )
    .await;
    assert_eq!(fenced["result"]["isError"], json!(true), "{fenced}");
    assert!(
        fenced["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("policy_denied")
    );

    let (status, scoped_minted) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/tokens",
            json!({
                "actor": "space-agent",
                "project_id": rig.project_id,
                "space_id": space_b,
                "role": "controller"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mint space-scoped: {scoped_minted}");
    let scoped_token = scoped_minted["token"].as_str().expect("token").to_owned();
    let (_, delegated) = mcp_call(
        &rig,
        &scoped_token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "browser_delegate_task",
                "arguments": { "task": format!("Open {BROWSER_ORIGIN}/in-space-b") }
            }
        }),
    )
    .await;
    assert_eq!(delegated["result"]["isError"], json!(false), "{delegated}");
    let run_id = delegated["result"]["structuredContent"]["run_id"]
        .as_str()
        .expect("run id")
        .to_owned();
    let (_, detail) = mcp_call(
        &rig,
        &scoped_token,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "browser_subagent_status",
                "arguments": { "run_id": run_id }
            }
        }),
    )
    .await;
    assert_eq!(detail["result"]["isError"], json!(false), "{detail}");
    assert_eq!(
        detail["result"]["structuredContent"]["run"]["space_id"],
        json!(space_b),
        "a space-scoped token must not fall back to the project's default space"
    );
}

#[tokio::test]
async fn browser_screenshot_blob_route_requires_auth_and_serves_png_with_headers() {
    let rig = rig().await;
    let space_id = create_browser_subagent_space(&rig).await;
    let (status, opened) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({
                "space_id": space_id,
                "url": format!("{BROWSER_ORIGIN}/shot")
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open session: {opened}");
    let session_id = opened["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();

    let (status, shot) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/screenshot"),
            json!({ "full_page": false }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "capture screenshot: {shot}");
    let sha256 = shot["blob_sha256"].as_str().expect("blob_sha256");
    assert_eq!(sha256.len(), 64);

    // Unauthenticated request must be rejected.
    let unauth_req = Request::builder()
        .method("GET")
        .uri(format!("/api/browser/screenshots/{sha256}"))
        .header(header::HOST, "127.0.0.1:7420")
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        .body(Body::empty())
        .expect("unauth request");
    let unauth_resp = rig
        .router
        .clone()
        .oneshot(unauth_req)
        .await
        .expect("oneshot");
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // Invalid hash returns 400.
    let bad_req = Request::builder()
        .method("GET")
        .uri("/api/browser/screenshots/not-a-sha256")
        .header(header::HOST, "127.0.0.1:7420")
        .header(header::AUTHORIZATION, format!("Bearer {DEVICE_TOKEN}"))
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        .body(Body::empty())
        .expect("bad hash request");
    let bad_resp = rig.router.clone().oneshot(bad_req).await.expect("oneshot");
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    // Missing valid sha256 returns 404.
    let missing_req = Request::builder()
        .method("GET")
        .uri(format!("/api/browser/screenshots/{}", "0".repeat(64)))
        .header(header::HOST, "127.0.0.1:7420")
        .header(header::AUTHORIZATION, format!("Bearer {DEVICE_TOKEN}"))
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        .body(Body::empty())
        .expect("missing request");
    let missing_resp = rig
        .router
        .clone()
        .oneshot(missing_req)
        .await
        .expect("oneshot");
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);

    // Authenticated request for the persisted screenshot returns PNG with security & cache headers.
    let ok_req = Request::builder()
        .method("GET")
        .uri(format!("/api/browser/screenshots/{sha256}"))
        .header(header::HOST, "127.0.0.1:7420")
        .header(header::AUTHORIZATION, format!("Bearer {DEVICE_TOKEN}"))
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        .body(Body::empty())
        .expect("ok request");
    let ok_resp = rig.router.clone().oneshot(ok_req).await.expect("oneshot");
    assert_eq!(ok_resp.status(), StatusCode::OK);
    assert_eq!(
        ok_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(
        ok_resp
            .headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("private, max-age=3600")
    );
    assert_eq!(
        ok_resp
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    let body = to_bytes(ok_resp.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let expected = braid_browser::engine::chromium::solid_color_png(10, 10, [12, 34, 56]);
    assert_eq!(body.as_ref(), expected.as_slice());
}

#[tokio::test]
async fn mcp_browser_act_broadcasts_agent_cursor_on_summary_stream() {
    let rig = rig().await;
    let space_id = create_browser_subagent_space(&rig).await;
    let (status, opened) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({
                "space_id": space_id,
                "url": format!("{BROWSER_ORIGIN}/cursor")
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open session: {opened}");
    let session_id = opened["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;

    let (_, acquired) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "browser_control",
                "arguments": {
                    "session_id": session_id,
                    "action": "acquire"
                }
            }
        }),
    )
    .await;
    assert_eq!(acquired["result"]["isError"], json!(false), "{acquired}");
    let fencing_token = acquired["result"]["structuredContent"]["lease"]["fencing_token"]
        .as_u64()
        .expect("fencing token");

    let mut global = rig
        .bus
        .open_global_subscription(&rig.storage)
        .await
        .expect("global subscription");

    let (_, acted) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "browser_act",
                "arguments": {
                    "session_id": session_id,
                    "fencing_token": fencing_token,
                    "kind": "click",
                    "x": 222.0,
                    "y": 333.5
                }
            }
        }),
    )
    .await;
    assert_eq!(acted["result"]["isError"], json!(false), "{acted}");
    let effects = &acted["result"]["structuredContent"]["effects"];
    assert_eq!(effects["settled"], json!(true), "effects: {effects}");
    assert_eq!(
        effects["url"],
        json!(format!("{BROWSER_ORIGIN}/cursor")),
        "effects: {effects}"
    );
    assert!(effects["console_errors"].is_array(), "effects: {effects}");

    let cursor = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let envelope = global.rx.recv().await.expect("summary stream open");
            if let braid_protocol::domain::ServerEvent::BrowserAgentCursor {
                session_id: sid,
                x,
                y,
                action_kind,
                label,
                timestamp_ms,
            } = envelope.event
            {
                return (sid, x, y, action_kind, label, timestamp_ms);
            }
        }
    })
    .await
    .expect("MCP browser_act must emit BrowserAgentCursor on summary stream");
    assert_eq!(cursor.0, session_id);
    assert_eq!(cursor.1, 222.0);
    assert_eq!(cursor.2, 333.5);
    assert_eq!(
        cursor.3,
        Some(braid_protocol::browser::BrowserActionKind::Click)
    );
    assert_eq!(cursor.4.as_deref(), Some("Click"));
    assert!(cursor.5 > 0);
}

#[tokio::test]
async fn mcp_session_open_returns_ready_fencing_token_and_accepts_key_alias() {
    let rig = rig().await;
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;

    let (_, opened) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "browser_session_open",
                "arguments": { "url": format!("{BROWSER_ORIGIN}/opened") }
            }
        }),
    )
    .await;
    assert_eq!(opened["result"]["isError"], json!(false), "{opened}");
    let structured = &opened["result"]["structuredContent"];
    let session_id = structured["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let fencing_token = structured["fencing_token"]
        .as_u64()
        .expect("session_open must return an active fencing token");
    assert!(fencing_token >= 1);
    assert_eq!(
        structured["lease"]["status"],
        json!("active"),
        "lease: {structured}"
    );

    let (_, acted) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "browser_act",
                "arguments": {
                    "session_id": session_id,
                    "fencing_token": fencing_token,
                    "kind": "key",
                    "key": "Enter"
                }
            }
        }),
    )
    .await;
    assert_eq!(acted["result"]["isError"], json!(false), "{acted}");
    assert_eq!(
        acted["result"]["structuredContent"]["action"]["action_kind"],
        json!("press"),
        "key must alias press: {acted}"
    );
}

#[tokio::test]
async fn mcp_navigate_existing_session_broadcasts_agent_opened_signal() {
    let rig = rig().await;
    let space_id = create_browser_subagent_space(&rig).await;
    let started = format!("{BROWSER_ORIGIN}/start");
    let (status, opened) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({
                "space_id": space_id,
                "thread_id": "thread-agent-navigate",
                "url": started
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open session: {opened}");
    let session_id = opened["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();
    let mut global = rig
        .bus
        .open_global_subscription(&rig.storage)
        .await
        .expect("global subscription");
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;
    let target = format!("{BROWSER_ORIGIN}/agent-page");

    let (_, navigated) = mcp_call(
        &rig,
        &token,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "browser_navigate",
                "arguments": {
                    "session_id": session_id,
                    "url": target
                }
            }
        }),
    )
    .await;
    assert_eq!(navigated["result"]["isError"], json!(false), "{navigated}");

    let mut surfaced = None;
    while let Ok(envelope) = global.rx.try_recv() {
        if let braid_protocol::domain::ServerEvent::BrowserSessionOpenedByAgent {
            session,
            project_id,
        } = envelope.event
        {
            surfaced = Some((session.session_id, session.url, project_id));
        }
    }
    assert_eq!(
        surfaced,
        Some((session_id, target, Some(rig.project_id.clone()),)),
        "agent navigation of an existing session must surface it with the Space project"
    );
}

#[tokio::test]
async fn rest_reload_mute_and_visit_history_routes_preserve_legacy_history() {
    let rig = rig().await;
    let space_id = create_browser_subagent_space(&rig).await;
    let (status, opened) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({
                "space_id": space_id,
                "url": format!("{BROWSER_ORIGIN}/start")
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open session: {opened}");
    let session_id = opened["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();
    assert_eq!(opened["session"]["muted"], json!(false));
    assert_eq!(opened["session"]["loading"], json!(false));

    // 1. Reload accepts both empty body (legacy) and JSON body `{ "ignore_cache": true }`.
    let (status, soft_reload) = send(
        &rig,
        RequestSpec::post_empty(&format!("/api/browser/sessions/{session_id}/reload"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty body reload: {soft_reload}");
    assert_eq!(soft_reload["session"]["session_id"], json!(session_id));

    let (status, hard_reload) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/reload"),
            json!({ "ignore_cache": true }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "hard reload: {hard_reload}");
    assert_eq!(hard_reload["session"]["session_id"], json!(session_id));

    // 2. Mute toggles session.muted and persists it.
    let (status, unauth_mute) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/mute"),
            json!({ "muted": true }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{unauth_mute}");

    let (status, muted_resp) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/mute"),
            json!({ "muted": true }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mute: {muted_resp}");
    assert_eq!(muted_resp["session"]["muted"], json!(true));

    // 3. Legacy GET /api/browser/sessions/{session_id}/history stays 100% compatible.
    let (status, history_state) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/sessions/{session_id}/history"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "legacy history: {history_state}");
    assert!(history_state.get("can_go_back").is_some());
    assert!(history_state.get("can_go_forward").is_some());
    assert!(history_state.get("zoom_percent").is_some());

    // 4. Navigations record sanitized visits, and space visit CRUD + clear/restore work end-to-end.
    for url in [
        format!("{BROWSER_ORIGIN}/docs?q=rust&token=secret-t&key=secret-k&code=oauth"),
        format!("{BROWSER_ORIGIN}/guide?tab=intro"),
    ] {
        let (status, nav) = send(
            &rig,
            RequestSpec::post(
                &format!("/api/browser/sessions/{session_id}/navigate"),
                json!({ "url": url }),
            )
            .bearer(DEVICE_TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "navigate: {nav}");
    }

    let (status, unauth_visits) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/visits")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{unauth_visits}");

    let (status, all_visits) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/visits?limit=10"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list visits: {all_visits}");
    let visits = all_visits["visits"].as_array().expect("visits array");
    assert_eq!(visits.len(), 2);
    let docs_visit = visits
        .iter()
        .find(|v| v["url"].as_str().unwrap_or_default().contains("/docs"))
        .expect("docs visit recorded");
    assert_eq!(
        docs_visit["url"],
        json!(format!("{BROWSER_ORIGIN}/docs?q=rust"))
    );

    let (status, filtered) = send(
        &rig,
        RequestSpec::get(&format!(
            "/api/browser/spaces/{space_id}/visits?q=guide&limit=5"
        ))
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "filtered visits: {filtered}");
    assert_eq!(filtered["visits"].as_array().expect("filtered").len(), 1);

    // Delete single visit
    let guide_id = filtered["visits"][0]["visit_id"]
        .as_str()
        .expect("visit_id")
        .to_owned();
    let (status, deleted) = send(
        &rig,
        RequestSpec::delete(&format!("/api/browser/spaces/{space_id}/visits/{guide_id}"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "delete visit: {deleted}");
    assert_eq!(deleted["visit_id"], json!(guide_id));

    // Clear remaining visits and undo via restore
    let (status, cleared) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/visits/clear"),
            json!({ "since_ms": null }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "clear visits: {cleared}");
    let cleared_items = cleared["visits"].as_array().expect("cleared visits");
    assert_eq!(cleared_items.len(), 1);

    let (status, empty) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/visits")).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "empty visits: {empty}");
    assert!(empty["visits"].as_array().expect("empty").is_empty());

    let (status, restored) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/visits/restore"),
            json!({ "visits": cleared_items }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "restore visits: {restored}");
    assert_eq!(restored["visits"].as_array().expect("restored").len(), 1);
}

#[tokio::test]
async fn browser_local_servers_and_trust_certificate_rest_endpoints() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let rig = rig().await;
    let space_id = create_browser_subagent_space(&rig).await;
    let (status, opened) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({
                "space_id": space_id,
                "url": format!("{BROWSER_ORIGIN}/start")
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open session: {opened}");
    let session_id = opened["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();

    // 1. Unauthenticated local-servers listing is rejected.
    let (status, _) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/local-servers")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 2. Bind an ephemeral local HTTP dev server and allow its port via REST.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        loop {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = socket.read(&mut buf).await;
                let body = "<html><head><title>API Dev Server</title></head><body>ok</body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        }
    });

    // Reject privileged port and non-loopback origin.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/local-servers/allow"),
            json!({ "port": 80 }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/local-servers/allow"),
            json!({ "port": port, "origin": format!("http://169.254.169.254:{port}") }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, allowed_body) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/local-servers/allow"),
            json!({ "port": port }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "allow local server: {allowed_body}");
    let allowed_ports = allowed_body["space"]["policy"]["allowed_localhost_ports"]
        .as_array()
        .expect("allowed_localhost_ports");
    assert!(allowed_ports.contains(&json!(port)));

    let (status, servers_body) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/local-servers"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list local servers: {servers_body}");
    let found = servers_body["servers"]
        .as_array()
        .expect("servers array")
        .iter()
        .find(|entry| entry["port"] == json!(port))
        .expect("ephemeral server must be discovered");
    assert_eq!(found["title"], json!("API Dev Server"));
    assert_eq!(found["allowed"], json!(true));
    server_task.abort();

    // 3. Allow port 8443 and simulate a local self-signed certificate failure + approval.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/local-servers/allow"),
            json!({ "port": 8443, "origin": "https://localhost:8443" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, nav_fail) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/navigate"),
            json!({ "url": "https://localhost:8443/app?sim_cert_err=1" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "structured nav error: {nav_fail}");
    assert_eq!(nav_fail["navigation_error"]["kind"], json!("cert_invalid"));
    assert_eq!(
        nav_fail["navigation_error"]["can_proceed_unsafe"],
        json!(true)
    );
    let challenge_id = nav_fail["navigation_error"]["challenge_id"]
        .as_str()
        .expect("challenge_id issued")
        .to_owned();

    let (status, trusted) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/trust-certificate"),
            json!({ "challenge_id": challenge_id }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "trust cert: {trusted}");
    assert!(trusted.get("navigation_error").is_none());
    assert!(trusted["session"].get("last_error").is_none());
    assert_eq!(
        trusted["session"]["url"],
        json!("https://localhost:8443/app?sim_cert_err=1")
    );

    // Reusing the same challenge fails with 404 NotFound.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/trust-certificate"),
            json!({ "challenge_id": challenge_id }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn viewport_appearance_download_cancel_rest_routes_and_upload_stage_mcp_loop() {
    let rig = rig().await;

    let (status, space_body) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/spaces",
            json!({
                "project_id": rig.project_id,
                "name": "M1U5 Space",
                "display_mode": "headless"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create space: {space_body}");
    let space_id = space_body["space"]["space_id"]
        .as_str()
        .expect("space_id")
        .to_owned();

    let (status, session_body) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({
                "space_id": space_id,
                "url": "https://example.com/upload"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open session: {session_body}");
    let session_id = session_body["session"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_owned();

    let (status, other_session_body) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({
                "space_id": space_id,
                "url": "https://example.com/other"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let other_session_id = other_session_body["session"]["session_id"]
        .as_str()
        .expect("other session_id")
        .to_owned();

    // 1. Viewport preset + reset REST routes.
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/viewport"),
            json!({
                "width": 390,
                "height": 844,
                "dpr_x100": 300,
                "mobile": true,
                "touch": true,
                "reset": false
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/viewport"),
            json!({ "reset": true }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // 2. Appearance REST route accepts dark/light/system and rejects unknown mode.
    for mode in ["dark", "light", "system"] {
        let (status, _) = send(
            &rig,
            RequestSpec::post(
                &format!("/api/browser/sessions/{session_id}/appearance"),
                json!({ "mode": mode }),
            )
            .bearer(DEVICE_TOKEN),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "appearance mode {mode}");
    }
    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{session_id}/appearance"),
            json!({ "mode": "sepia" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 3. Download cancel REST route enforces session ownership and updates status.
    let now = braid_core::now_ms();
    rig.storage
        .insert_browser_download(&BrowserDownload {
            download_id: "dl-rest-1".to_owned(),
            session_id: session_id.clone(),
            url: "https://example.com/archive.tar.gz".to_owned(),
            redirect_origin: None,
            filename: "archive.tar.gz".to_owned(),
            mime: "application/gzip".to_owned(),
            size_bytes: 512,
            total_bytes: Some(2048),
            received_bytes: Some(512),
            guid: Some("dl-rest-1".to_owned()),
            sandbox_path: "/sandbox/archive.tar.gz".to_owned(),
            status: BrowserDownloadStatus::Downloading,
            approval_id: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("seed active download");

    let (status, _) = send(
        &rig,
        RequestSpec::post_empty(&format!(
            "/api/browser/sessions/{other_session_id}/downloads/dl-rest-1/cancel"
        ))
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, cancel_body) = send(
        &rig,
        RequestSpec::post_empty(&format!(
            "/api/browser/sessions/{session_id}/downloads/dl-rest-1/cancel"
        ))
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cancel download: {cancel_body}");
    assert_eq!(cancel_body["download"]["download_id"], json!("dl-rest-1"));
    assert_eq!(cancel_body["download"]["status"], json!("cancelled"));

    // 4. MCP browser_upload_stage -> browser_upload loop (and subagent restriction).
    let (status, token_body) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/tokens/mint",
            json!({
                "actor": "agent-upload",
                "project_id": rig.project_id,
                "role": "controller"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let controller_token = token_body["token"].as_str().expect("token").to_owned();

    let (status, tools_body) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
        )
        .bearer(&controller_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tool_names: Vec<&str> = tools_body["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(
        tool_names.contains(&"browser_upload_stage"),
        "tools/list must expose browser_upload_stage: {tool_names:?}"
    );

    let sample_file = rig._dir.path().join("upload-fixture.txt");
    std::fs::write(&sample_file, b"hello upload sandbox").expect("write fixture");

    // Stage through MCP browser_upload_stage.
    let (status, stage_body) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "browser_upload_stage",
                    "arguments": {
                        "session_id": session_id,
                        "source_path": sample_file.to_string_lossy()
                    }
                }
            }),
        )
        .bearer(&controller_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mcp upload stage: {stage_body}");
    assert_eq!(stage_body["result"]["isError"], json!(false));
    let upload_id = stage_body["result"]["structuredContent"]["staged_upload"]["upload_id"]
        .as_str()
        .expect("staged_upload.upload_id")
        .to_owned();
    assert_eq!(
        stage_body["result"]["structuredContent"]["upload_id"],
        json!(upload_id)
    );
    assert_eq!(
        stage_body["result"]["structuredContent"]["staged_upload"]["filename"],
        json!("upload-fixture.txt")
    );

    // Acquire control lease so browser_upload has a valid fencing token.
    let (status, lease_body) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "browser_control",
                    "arguments": {
                        "session_id": session_id,
                        "action": "acquire"
                    }
                }
            }),
        )
        .bearer(&controller_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let fencing_token = lease_body["result"]["structuredContent"]["lease"]["fencing_token"]
        .as_u64()
        .expect("fencing_token");

    let (status, upload_body) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "browser_upload",
                    "arguments": {
                        "session_id": session_id,
                        "staged_file_ids": [upload_id],
                        "fencing_token": fencing_token
                    }
                }
            }),
        )
        .bearer(&controller_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mcp upload submit: {upload_body}");
    assert_eq!(upload_body["result"]["isError"], json!(false));
    assert!(upload_body["result"]["structuredContent"]["approval_id"].is_null());

    // Restricted browser_subagent token must still be denied browser_upload_stage.
    let (status, subagent_token_body) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/tokens/mint",
            json!({
                "actor": "subagent:test",
                "project_id": rig.project_id,
                "session_ids": [session_id],
                "role": "browser_subagent"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let subagent_token = subagent_token_body["token"]
        .as_str()
        .expect("subagent token")
        .to_owned();

    let (status, denied_body) = send(
        &rig,
        RequestSpec::post(
            "/mcp",
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "browser_upload_stage",
                    "arguments": {
                        "session_id": session_id,
                        "source_path": sample_file.to_string_lossy()
                    }
                }
            }),
        )
        .bearer(&subagent_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(denied_body["result"]["isError"], json!(true));
    let error_text = denied_body["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        error_text.contains("policy_denied"),
        "browser_subagent must receive policy_denied: {error_text}"
    );
}

#[tokio::test]
async fn rest_browser_grab_and_console_clear_routes_validate_and_respond() {
    let rig = rig().await;
    let space_id = create_space(&rig, Some(&rig.project_id)).await;
    seed_session(&rig.storage, &space_id, "session-1").await;

    let hover_body = json!({ "x": 12.5, "y": 24.0 });
    let grab_body = json!({ "x": 12.5, "y": 24.0, "include_screenshot": true });

    // 1. All three new routes require authentication.
    for (path, body) in [
        (
            "/api/browser/sessions/session-1/grab/hover",
            Some(hover_body.clone()),
        ),
        (
            "/api/browser/sessions/session-1/grab",
            Some(grab_body.clone()),
        ),
        ("/api/browser/sessions/session-1/console/clear", None),
    ] {
        let spec = match body {
            Some(body) => RequestSpec::post(path, body),
            None => RequestSpec::post_empty(path),
        };
        let (status, _) = send(&rig, spec).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "unauthenticated {path}");
    }

    // 2. Missing sessions map to 404 on all three routes.
    for (path, body) in [
        (
            "/api/browser/sessions/missing/grab/hover",
            Some(hover_body.clone()),
        ),
        (
            "/api/browser/sessions/missing/grab",
            Some(grab_body.clone()),
        ),
        ("/api/browser/sessions/missing/console/clear", None),
    ] {
        let spec = match body {
            Some(body) => RequestSpec::post(path, body).bearer(DEVICE_TOKEN),
            None => RequestSpec::post_empty(path).bearer(DEVICE_TOKEN),
        };
        let (status, _) = send(&rig, spec).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "missing session on {path}");
    }

    // 3. Hover returns the highlighted element metadata.
    let (status, hover) = send(
        &rig,
        RequestSpec::post("/api/browser/sessions/session-1/grab/hover", hover_body)
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "grab hover failed: {hover}");
    assert_eq!(hover["found"], json!(true));
    assert_eq!(hover["tag_name"], json!("button"));
    assert_eq!(hover["component_name"], json!("SaveButton"));
    assert_eq!(hover["rect"]["width"], json!(120.0));

    // 4. Grab persists the element-cropped PNG and returns its blob hash.
    let (status, grabbed) = send(
        &rig,
        RequestSpec::post("/api/browser/sessions/session-1/grab", grab_body).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "grab element failed: {grabbed}");
    let payload = &grabbed["payload"];
    assert_eq!(payload["tag_name"], json!("button"));
    assert_eq!(payload["selector"], json!("#save"));
    assert_eq!(payload["computed_styles"]["display"], json!("inline-flex"));
    let sha256 = payload["screenshot_blob_sha256"]
        .as_str()
        .expect("screenshot_blob_sha256");
    assert_eq!(sha256.len(), 64);
    let blob_req = Request::builder()
        .method("GET")
        .uri(format!("/api/browser/screenshots/{sha256}"))
        .header(header::HOST, "127.0.0.1:7420")
        .header(header::AUTHORIZATION, format!("Bearer {DEVICE_TOKEN}"))
        .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 40000))))
        .body(Body::empty())
        .expect("blob request");
    let blob_resp = rig.router.clone().oneshot(blob_req).await.expect("oneshot");
    assert_eq!(blob_resp.status(), StatusCode::OK);
    assert_eq!(
        blob_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("image/png")
    );

    let (status, grabbed_without_shot) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions/session-1/grab",
            json!({ "x": 12.5, "y": 24.0, "include_screenshot": false }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        grabbed_without_shot["payload"]
            .get("screenshot_blob_sha256")
            .is_none()
            || grabbed_without_shot["payload"]["screenshot_blob_sha256"].is_null()
    );

    // 5. Clear console returns 204 No Content.
    let (status, _) = send(
        &rig,
        RequestSpec::post_empty("/api/browser/sessions/session-1/console/clear")
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn rest_browser_prompts_memory_saver_and_restore_routes() {
    let rig = rig().await;
    let space_id = create_space(&rig, Some(&rig.project_id)).await;
    let (status, first) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({ "space_id": space_id, "url": "https://example.com/first" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open first: {first}");
    let first_id = first["session"]["session_id"]
        .as_str()
        .expect("first session")
        .to_owned();
    let (status, second) = send(
        &rig,
        RequestSpec::post(
            "/api/browser/sessions",
            json!({ "space_id": space_id, "url": "https://example.com/second" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "open second: {second}");
    let second_id = second["session"]["session_id"]
        .as_str()
        .expect("second session")
        .to_owned();

    // Unauthenticated prompt list is rejected like every other /api/browser route.
    let (status, _) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/sessions/{first_id}/prompts")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, prompts) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/sessions/{first_id}/prompts")).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "list prompts: {prompts}");
    assert_eq!(prompts["prompts"], json!([]));

    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/sessions/{first_id}/prompts/missing/respond"),
            json!({ "accept": true }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Backdate both tabs beyond four idle hours; only one non-last tab is discarded.
    let old = braid_core::now_ms() - 5 * 60 * 60 * 1000;
    for session_id in [&first_id, &second_id] {
        let mut stored = rig
            .storage
            .get_browser_session(session_id)
            .await
            .expect("read session")
            .expect("session exists");
        stored.updated_at = old;
        rig.storage
            .upsert_browser_session(&stored)
            .await
            .expect("backdate session");
    }
    let (status, swept) = send(
        &rig,
        RequestSpec::post_empty(&format!(
            "/api/browser/spaces/{space_id}/memory-saver/sweep"
        ))
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "sweep: {swept}");
    let discarded = swept["discarded_session_ids"]
        .as_array()
        .expect("discarded ids")
        .clone();
    assert_eq!(discarded.len(), 1, "sweep: {swept}");
    let discarded_id = discarded[0].as_str().expect("discarded id").to_owned();
    assert!(discarded_id == first_id || discarded_id == second_id);

    let (status, restored) = send(
        &rig,
        RequestSpec::post_empty(&format!("/api/browser/sessions/{discarded_id}/restore"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "restore: {restored}");
    assert_eq!(restored["session"]["session_id"], json!(discarded_id));
    assert_ne!(restored["session"]["discarded"], json!(true));

    let (status, _) = send(
        &rig,
        RequestSpec::post_empty("/api/browser/sessions/missing/restore").bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rest_browser_identity_cookies_extensions_and_passwords_routes_and_mcp_isolation() {
    let rig = rig().await;
    let space_id = create_space(&rig, Some(&rig.project_id)).await;
    seed_session(&rig.storage, &space_id, "session-1").await;

    // Unauthenticated access to a new route is rejected.
    let (status, _) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/passwords")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Identity update persists profile metadata and hydrates subsequent GETs.
    let (status, updated) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/identity"),
            json!({ "user_agent_mode": "clean", "profile_scope": "per_thread" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "identity update: {updated}");
    assert_eq!(updated["space"]["user_agent_mode"], json!("clean"));
    assert_eq!(updated["space"]["profile_scope"], json!("per_thread"));
    let (status, reread) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}")).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "space reread: {reread}");
    assert_eq!(reread["space"]["user_agent_mode"], json!("clean"));
    assert_eq!(reread["space"]["profile_scope"], json!("per_thread"));

    let (status, bad_identity) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/identity"),
            json!({ "user_agent_mode": "unknown" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_identity}");

    // Cookie import counts device-bound and invalid entries as skipped with warnings.
    let (status, imported) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/cookies/import"),
            json!({
                "cookies": [
                    {
                        "name": "SID",
                        "value": "session-value",
                        "domain": ".example.com",
                        "path": "/",
                        "secure": true,
                        "http_only": true,
                        "same_site": "Lax",
                        "expires": 1900000000
                    },
                    {
                        "name": "__Secure-1PSIDTS",
                        "value": "device-bound",
                        "domain": ".google.com"
                    },
                    {
                        "name": "",
                        "value": "invalid",
                        "domain": "example.com"
                    }
                ]
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "cookie import: {imported}");
    assert_eq!(imported["imported_count"], json!(1));
    assert_eq!(imported["skipped_count"], json!(2));
    assert_eq!(imported["warnings"].as_array().expect("warnings").len(), 2);

    let (status, _) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/cookies/clear"),
            json!({ "domain": ".example.com" }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(
        &rig,
        RequestSpec::post_empty(&format!("/api/browser/spaces/{space_id}/cookies/clear"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // MV3 extension lifecycle: load, list, toggle, remove; MV2 is rejected.
    let ext_root = rig._dir.path().join("extensions");
    let mv3_dir = ext_root.join("mv3");
    std::fs::create_dir_all(&mv3_dir).expect("mv3 dir");
    std::fs::write(
        mv3_dir.join("manifest.json"),
        serde_json::to_vec(&json!({
            "manifest_version": 3,
            "name": "REST MV3",
            "version": "1.0.0"
        }))
        .expect("manifest"),
    )
    .expect("write manifest");
    let mv2_dir = ext_root.join("mv2");
    std::fs::create_dir_all(&mv2_dir).expect("mv2 dir");
    std::fs::write(
        mv2_dir.join("manifest.json"),
        serde_json::to_vec(&json!({
            "manifest_version": 2,
            "name": "REST MV2",
            "version": "1.0.0"
        }))
        .expect("manifest"),
    )
    .expect("write manifest");

    let (status, loaded) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/extensions"),
            json!({ "path": mv3_dir.to_string_lossy() }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "load extension: {loaded}");
    assert_eq!(loaded["enabled"], json!(true));
    assert_eq!(loaded["name"], json!("REST MV3"));
    let extension_id = loaded["extension_id"]
        .as_str()
        .expect("extension id")
        .to_owned();

    let (status, listed) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/extensions"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["extensions"].as_array().expect("extensions").len(),
        1
    );

    let (status, toggled) = send(
        &rig,
        RequestSpec {
            method: "PATCH",
            path: &format!("/api/browser/spaces/{space_id}/extensions/{extension_id}"),
            bearer: Some(DEVICE_TOKEN),
            cookie: None,
            origin: None,
            host: None,
            body: Some(json!({ "enabled": false })),
        },
    )
    .await;
    assert_eq!(status, StatusCode::OK, "toggle extension: {toggled}");
    assert_eq!(toggled["enabled"], json!(false));

    let (status, rejected) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/extensions"),
            json!({ "path": mv2_dir.to_string_lossy() }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    let rejected_message = rejected["message"].as_str().unwrap_or_default();
    assert!(
        rejected_message.contains("Manifest V2"),
        "{rejected_message}"
    );
    assert!(
        rejected_message.contains("Manifest V3"),
        "{rejected_message}"
    );

    let (status, _) = send(
        &rig,
        RequestSpec::delete(&format!(
            "/api/browser/spaces/{space_id}/extensions/{extension_id}"
        ))
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, empty) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/extensions"))
            .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert!(
        empty["extensions"]
            .as_array()
            .expect("extensions")
            .is_empty()
    );

    // Password vault REST surface never leaks plaintext in save/list responses.
    let secret = "super-secret-password-value";
    let (status, saved) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/passwords"),
            json!({
                "origin": "https://accounts.example.com/login",
                "username": "alice",
                "password": secret,
                "note": "work account"
            }),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "save password: {saved}");
    assert!(saved.get("entry_id").is_some());
    assert!(saved.get("password").is_none());
    assert!(!saved.to_string().contains(secret));
    let entry_id = saved["entry_id"].as_str().expect("entry id").to_owned();

    let (status, listed_passwords) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/passwords")).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed_passwords}");
    assert_eq!(
        listed_passwords["entries"]
            .as_array()
            .expect("entries")
            .len(),
        1
    );
    assert!(!listed_passwords.to_string().contains(secret));
    assert!(
        listed_passwords["entries"][0].get("password").is_none(),
        "list response must never contain a password field"
    );

    let (status, revealed) = send(
        &rig,
        RequestSpec::post(
            &format!("/api/browser/spaces/{space_id}/passwords/{entry_id}/reveal"),
            json!({}),
        )
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "reveal password: {revealed}");
    assert_eq!(revealed["password"], json!(secret));

    // MCP exposes no password tools and calls to guessed password tool names fail.
    let token = mint_scoped_token(&rig, Some(&rig.project_id)).await;
    let (_, tools_response) = mcp_call(
        &rig,
        &token,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    )
    .await;
    let tool_names: Vec<&str> = tools_response["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(tool_names.len(), 20);
    assert!(
        tool_names.iter().all(|name| !name.contains("password")),
        "MCP must not expose password tools: {tool_names:?}"
    );
    for (index, name) in [
        "browser_passwords_list",
        "browser_password_reveal",
        "browser_reveal_password",
    ]
    .into_iter()
    .enumerate()
    {
        let (_, attempt) = mcp_call(
            &rig,
            &token,
            json!({
                "jsonrpc": "2.0",
                "id": 10 + index,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": { "space_id": space_id, "entry_id": entry_id }
                }
            }),
        )
        .await;
        assert_eq!(
            attempt["result"]["isError"],
            json!(true),
            "MCP must reject password tool `{name}`: {attempt}"
        );
    }

    let (status, _) = send(
        &rig,
        RequestSpec::delete(&format!(
            "/api/browser/spaces/{space_id}/passwords/{entry_id}"
        ))
        .bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, empty_passwords) = send(
        &rig,
        RequestSpec::get(&format!("/api/browser/spaces/{space_id}/passwords")).bearer(DEVICE_TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{empty_passwords}");
    assert!(
        empty_passwords["entries"]
            .as_array()
            .expect("entries")
            .is_empty()
    );
}
