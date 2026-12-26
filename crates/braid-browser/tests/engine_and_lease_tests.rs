use braid_core::sync::MutexRecovery;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_browser::cdp::{CdpClient, CdpTransport, LoopbackWsTransport, PipeTransport};
use braid_browser::engine::discovery::{BrowserInstallSource, cft_platform_identifier};
use braid_browser::engine::{
    BrowserDiscovery, BrowserDiscoveryConfig, BrowserEngine, BrowserLaunchConfig,
    BrowserProxyConfig, BrowserSpaceRuntime, ChromiumEngine, ChromiumEngineConfig, EngineEvent,
    NavigationOutcome, SCREENCAST_MAX_FRAMES_IN_FLIGHT, ScreencastConfig, build_screencast_frame,
};
use braid_browser::error::BrowserError;
use braid_browser::lease::{BrowserLeaseManager, LeaseConfig};
use braid_browser::session::{BrowserSessionConfig, BrowserSessionManager};
use braid_browser::space::{BrowserSpaceConfig, BrowserSpaceManager};
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserCapabilities, BrowserDisplayMode, BrowserPolicy,
    BrowserPrepareRuntimeRequest, BrowserScreenshotRequest, BrowserScreenshotResponse,
    BrowserSession, BrowserSessionStatus, BrowserSnapshot, BrowserSnapshotRequest, BrowserSpace,
    BrowserSpaceStatus, CreateBrowserSpaceRequest, LeaseOwnerKind, LeaseStatus,
    NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
    SCREENCAST_FRAME_FLAG_KEYFRAME, SCREENCAST_FRAME_FORMAT_JPEG, SCREENCAST_FRAME_FORMAT_WEBP,
    SCREENCAST_FRAME_HEADER_LEN, SCREENCAST_FRAME_MAGIC, SCREENCAST_FRAME_VERSION,
    ScreencastFrameHeader,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex};
use tokio::sync::broadcast;

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(3600),
    })
    .await
    .expect("storage should open")
}

fn test_dir() -> TempDir {
    tempfile::tempdir().expect("temp dir")
}

struct MockEngine {
    launched: Mutex<Vec<BrowserLaunchConfig>>,
    stopped: Mutex<Vec<String>>,
    events: broadcast::Sender<EngineEvent>,
    counter: AtomicU64,
}

impl MockEngine {
    fn new() -> Self {
        let (events, _) = broadcast::channel(128);
        Self {
            launched: Mutex::new(Vec::new()),
            stopped: Mutex::new(Vec::new()),
            events,
            counter: AtomicU64::new(1),
        }
    }

    fn emit(&self, event: EngineEvent) {
        let _ = self.events.send(event);
    }
}

#[async_trait]
impl BrowserEngine for MockEngine {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn capabilities(&self) -> BrowserCapabilities {
        BrowserCapabilities {
            supports_browser: true,
            browser_engine: "mock".to_owned(),
            ..Default::default()
        }
    }

    async fn launch_space(
        &self,
        space: &BrowserSpace,
        config: &BrowserLaunchConfig,
    ) -> braid_browser::error::BrowserResult<BrowserSpaceRuntime> {
        self.launched.lock_or_recover().push(config.clone());
        Ok(BrowserSpaceRuntime {
            space_id: space.space_id.clone(),
            engine: "mock".to_owned(),
            process_id: Some(4242),
            display_mode: config.display_mode,
            browser_version: Some("128.0.mock".to_owned()),
            native_window_available: config.display_mode == BrowserDisplayMode::Headful,
        })
    }

    async fn stop_space(&self, space_id: &str) -> braid_browser::error::BrowserResult<()> {
        self.stopped.lock_or_recover().push(space_id.to_owned());
        Ok(())
    }

    async fn create_session(
        &self,
        space_id: &str,
        request: &OpenBrowserSessionRequest,
    ) -> braid_browser::error::BrowserResult<BrowserSession> {
        let counter = self.counter.fetch_add(1, Ordering::Relaxed);
        let now = braid_core::now_ms();
        Ok(BrowserSession {
            session_id: format!("mock-session-{counter}"),
            space_id: space_id.to_owned(),
            thread_id: request.thread_id.clone(),
            target_id: Some(format!("mock-target-{counter}")),
            url: request
                .url
                .clone()
                .unwrap_or_else(|| "about:blank".to_owned()),
            title: "Mock".to_owned(),
            status: BrowserSessionStatus::Active,
            last_snapshot_id: None,
            created_at: now,
            updated_at: now,
            ..Default::default()
        })
    }

    async fn close_session(&self, _session_id: &str) -> braid_browser::error::BrowserResult<()> {
        Ok(())
    }

    async fn navigate(
        &self,
        _session_id: &str,
        request: &NavigateBrowserRequest,
        _policy: &BrowserPolicy,
    ) -> braid_browser::error::BrowserResult<NavigationOutcome> {
        let now = braid_core::now_ms();
        Ok(NavigationOutcome {
            session: BrowserSession {
                session_id: "mock-session".to_owned(),
                url: request.url.clone(),
                title: "Mock".to_owned(),
                status: BrowserSessionStatus::Active,
                created_at: now,
                updated_at: now,
                ..Default::default()
            },
            final_url: request.url.clone(),
            title: "Mock".to_owned(),
            navigation_occurred: true,
            policy_decision: PolicyDecision::Allow,
            policy_rule_id: None,
            navigation_error: None,
        })
    }

    async fn capture_snapshot(
        &self,
        _session_id: &str,
        _request: &BrowserSnapshotRequest,
    ) -> braid_browser::error::BrowserResult<BrowserSnapshot> {
        Ok(BrowserSnapshot::default())
    }

    async fn act(
        &self,
        _session_id: &str,
        _request: &BrowserActRequest,
    ) -> braid_browser::error::BrowserResult<BrowserActResponse> {
        Ok(BrowserActResponse::default())
    }

    async fn screenshot(
        &self,
        _session_id: &str,
        _request: &BrowserScreenshotRequest,
    ) -> braid_browser::error::BrowserResult<BrowserScreenshotResponse> {
        Ok(BrowserScreenshotResponse::default())
    }

    async fn set_download_behavior(
        &self,
        _space_id: &str,
        _directory: &Path,
    ) -> braid_browser::error::BrowserResult<()> {
        Ok(())
    }

    async fn start_screencast(
        &self,
        _session_id: &str,
        _config: &ScreencastConfig,
    ) -> braid_browser::error::BrowserResult<()> {
        Ok(())
    }

    async fn stop_screencast(&self, _session_id: &str) -> braid_browser::error::BrowserResult<()> {
        Ok(())
    }

    async fn open_native_window(
        &self,
        _session_id: &str,
    ) -> braid_browser::error::BrowserResult<()> {
        Ok(())
    }

    fn subscribe_events(&self) -> Option<broadcast::Receiver<EngineEvent>> {
        Some(self.events.subscribe())
    }

    async fn health(&self, _space_id: &str) -> braid_browser::error::BrowserResult<bool> {
        Ok(true)
    }
}

async fn read_nul_frame(reader: &mut BufReader<tokio::io::ReadHalf<DuplexStream>>) -> Vec<u8> {
    let mut frame = Vec::new();
    let read = reader.read_until(0, &mut frame).await.expect("read frame");
    assert!(read > 0, "expected a complete frame");
    assert_eq!(frame.pop(), Some(0), "frame must end with NUL");
    frame
}

async fn write_nul_frame(writer: &mut tokio::io::WriteHalf<DuplexStream>, value: &Value) {
    let mut bytes = serde_json::to_vec(value).expect("serialize frame");
    bytes.push(0);
    writer.write_all(&bytes).await.expect("write frame");
    writer.flush().await.expect("flush frame");
}

#[tokio::test]
async fn pipe_transport_frames_are_nul_delimited_and_reuse_buffer() {
    let (client_io, server_io) = duplex(4096);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (server_read, mut server_write) = tokio::io::split(server_io);
    let transport = Arc::new(PipeTransport::from_reader_writer(client_read, client_write));
    assert_eq!(transport.transport_name(), "pipe");
    assert!(transport.is_open());
    assert!(transport.is_connected());

    let sender = Arc::clone(&transport);
    tokio::spawn(async move {
        sender
            .send_frame(br#"{"id":1}"#)
            .await
            .expect("send first frame");
        sender
            .send_frame(br#"{"id":2}"#)
            .await
            .expect("send second frame");
    });

    let mut reader = BufReader::new(server_read);
    let first = read_nul_frame(&mut reader).await;
    let second = read_nul_frame(&mut reader).await;
    assert_eq!(first, br#"{"id":1}"#);
    assert_eq!(second, br#"{"id":2}"#);

    server_write
        .write_all(b"{\"id\":2,\"result\":{\"ok\":true}}\0{\"method\":\"Ready\"}\0")
        .await
        .expect("write coalesced frames");
    server_write.flush().await.expect("flush frames");

    let mut buffer = Vec::new();
    assert!(transport.recv_frame_into(&mut buffer).await.expect("frame"));
    assert_eq!(buffer, br#"{"id":2,"result":{"ok":true}}"#);
    let capacity = buffer.capacity();
    assert!(capacity > 0);
    assert!(transport.recv_frame_into(&mut buffer).await.expect("frame"));
    assert_eq!(buffer, br#"{"method":"Ready"}"#);
    assert!(buffer.capacity() >= capacity);

    drop(reader);
    drop(server_write);
    assert!(!transport.recv_frame_into(&mut buffer).await.expect("eof"));
    assert!(!transport.is_open());

    let unconnected = PipeTransport::new();
    assert!(matches!(
        unconnected.send_frame(b"{}").await,
        Err(BrowserError::InvalidRequest(_))
    ));
    assert!(matches!(
        unconnected.recv_frame().await,
        Err(BrowserError::InvalidRequest(_))
    ));
    unconnected.close().await.expect("close unconnected");
}

#[tokio::test]
async fn cdp_client_correlates_out_of_order_responses_and_broadcasts_events() {
    let (client_io, server_io) = duplex(8192);
    let (client_read, client_write) = tokio::io::split(client_io);
    let (server_read, server_write) = tokio::io::split(server_io);
    let transport = Arc::new(PipeTransport::from_reader_writer(client_read, client_write));
    let client = Arc::new(CdpClient::new(transport));
    let mut events = client.subscribe_events();

    let server = tokio::spawn(async move {
        let mut reader = BufReader::new(server_read);
        let mut writer = server_write;
        let mut ids = HashMap::new();
        for _ in 0..3 {
            let frame = read_nul_frame(&mut reader).await;
            let request: Value = serde_json::from_slice(&frame).expect("request json");
            ids.insert(
                request["method"].as_str().unwrap_or_default().to_owned(),
                request["id"].as_u64().expect("request id"),
            );
        }
        write_nul_frame(
            &mut writer,
            &json!({
                "id": ids["Echo.Fast"],
                "result": { "value": "fast" }
            }),
        )
        .await;
        write_nul_frame(
            &mut writer,
            &json!({
                "method": "Page.loadEventFired",
                "params": { "timestamp": 123.0 },
                "sessionId": "target-session",
            }),
        )
        .await;
        write_nul_frame(
            &mut writer,
            &json!({
                "id": ids["Echo.Fail"],
                "error": { "code": -32000, "message": "boom" }
            }),
        )
        .await;
        write_nul_frame(
            &mut writer,
            &json!({
                "id": ids["Echo.Slow"],
                "result": { "value": "slow" }
            }),
        )
        .await;
    });

    let slow = client.send_command("Echo.Slow", json!({"n": 1}), Some("target-session"));
    let fast = client.send_command("Echo.Fast", json!({}), None);
    let fail = client.send_command("Echo.Fail", json!({}), None);
    let (slow, fast, fail) = tokio::join!(slow, fast, fail);
    assert_eq!(slow.expect("slow result")["value"], json!("slow"));
    assert_eq!(fast.expect("fast result")["value"], json!("fast"));
    match fail {
        Err(BrowserError::Cdp(message)) => {
            assert!(message.contains("Echo.Fail"));
            assert!(message.contains("boom"));
        }
        other => panic!("expected CDP error, got {other:?}"),
    }

    let event = tokio::time::timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("event timeout")
        .expect("event receive");
    assert_eq!(event.method.as_deref(), Some("Page.loadEventFired"));
    assert_eq!(event.session_id.as_deref(), Some("target-session"));

    let decoded: braid_browser::cdp::CdpResponse =
        CdpClient::<PipeTransport>::decode_response(br#"{"id":9,"result":{"x":1}}"#)
            .expect("decode response");
    assert_eq!(decoded.id, Some(9));
    assert_eq!(decoded.result, Some(json!({"x": 1})));

    server.await.expect("server task");
    client.close().await.expect("client close");
}

#[tokio::test]
async fn loopback_transport_stays_safe_when_unconnected() {
    let transport = LoopbackWsTransport::new();
    assert_eq!(transport.transport_name(), "loopback_ws");
    assert!(transport.is_open());
    assert!(matches!(
        transport.send_frame(b"{}").await,
        Err(BrowserError::InvalidRequest(_))
    ));
    assert!(matches!(
        transport.recv_frame().await,
        Err(BrowserError::InvalidRequest(_))
    ));
}

#[cfg(unix)]
fn write_executable_script(path: &Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent dir");
    }
    std::fs::write(path, contents).expect("write script");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[tokio::test]
async fn discovery_finds_custom_browser_and_cached_cft() {
    let dir = test_dir();
    let custom = dir.path().join("custom-chrome");
    #[cfg(unix)]
    write_executable_script(&custom, "#!/bin/sh\necho \"Google Chrome 130.0.1234.5\"\n");
    #[cfg(not(unix))]
    std::fs::write(&custom, "custom").expect("write custom");

    let platform = cft_platform_identifier().expect("supported host platform");
    assert!(matches!(
        platform,
        "mac-arm64" | "mac-x64" | "linux64" | "win64"
    ));
    let (folder, relative) = match platform {
        "mac-arm64" => (
            "chrome-mac-arm64",
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ),
        "mac-x64" => (
            "chrome-mac-x64",
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ),
        "linux64" => ("chrome-linux64", "chrome"),
        _ => ("chrome-win64", "chrome.exe"),
    };
    let version = "150.0.7922.10";
    let cft_root = dir.path().join("cft");
    let cft_executable = cft_root
        .join(version)
        .join(platform)
        .join(folder)
        .join(relative);
    if let Some(parent) = cft_executable.parent() {
        std::fs::create_dir_all(parent).expect("cft parent");
    }
    std::fs::write(&cft_executable, "cft binary").expect("write cft");

    let discovery = BrowserDiscovery::new(BrowserDiscoveryConfig {
        custom_path: Some(custom.clone()),
        cft_root: cft_root.clone(),
    });
    let installation = discovery
        .discover()
        .await
        .expect("discover succeeds")
        .expect("custom browser found");
    assert_eq!(installation.source, BrowserInstallSource::Custom);
    assert_eq!(installation.executable_path, custom);
    assert_eq!(installation.engine, "chromium");
    #[cfg(unix)]
    assert_eq!(installation.version.as_deref(), Some("130.0.1234.5"));

    let cached = discovery
        .discover_cft_cache()
        .expect("cached cft discovered");
    assert_eq!(cached.source, BrowserInstallSource::CftCache);
    assert_eq!(cached.executable_path, cft_executable);
    assert_eq!(cached.version.as_deref(), Some(version));

    let capabilities = BrowserCapabilities {
        supports_browser: true,
        browser_engine: "chromium".to_owned(),
        supports_cft_download: true,
        ..Default::default()
    };
    let status = discovery.runtime_status(&capabilities).await;
    assert!(status.browser_found);
    assert_eq!(status.source, "custom");
    assert_eq!(status.engine, "chromium");
    assert!(status.cft_available);
    assert!(status.cft_installed);
    assert_eq!(status.cft_version.as_deref(), Some(version));
    assert_eq!(
        status.cft_path.as_deref(),
        Some(cft_executable.to_str().unwrap())
    );

    let invalid = discovery
        .install_cft(
            &BrowserPrepareRuntimeRequest {
                version: Some(String::new()),
                force: false,
            },
            None,
        )
        .await;
    assert!(matches!(invalid, Err(BrowserError::InvalidRequest(_))));
}

#[tokio::test]
async fn ensuring_existing_project_space_headless_stops_headful_runtime() {
    let dir = test_dir();
    let storage = open_storage(&dir.path().join("data")).await;
    let engine = Arc::new(MockEngine::new());
    let profiles_root = dir.path().join("profiles");
    let manager = BrowserSpaceManager::new(
        storage.clone(),
        engine.clone(),
        BrowserSpaceConfig {
            profiles_root,
            max_sessions_per_space: 16,
            max_sessions_total: 64,
        },
    );
    let space = manager
        .ensure_project_space("proj-mode", "Mode", BrowserDisplayMode::Headful)
        .await
        .expect("headful space");
    let now = braid_core::now_ms();
    storage
        .upsert_browser_session(&BrowserSession {
            session_id: "session-mode".to_owned(),
            space_id: space.space_id.clone(),
            status: BrowserSessionStatus::Active,
            created_at: now,
            updated_at: now,
            ..Default::default()
        })
        .await
        .expect("session row");

    let normalized = manager
        .ensure_project_space("proj-mode", "Mode", BrowserDisplayMode::Headless)
        .await
        .expect("normalized space");
    assert_eq!(normalized.space_id, space.space_id);
    assert_eq!(normalized.display_mode, BrowserDisplayMode::Headless);
    assert_eq!(normalized.status, BrowserSpaceStatus::Closed);
    assert!(
        engine.stopped.lock_or_recover().contains(&space.space_id),
        "switching a space to headless must stop its headful runtime"
    );
    let session = storage
        .get_browser_session("session-mode")
        .await
        .expect("session read")
        .expect("session present");
    assert_eq!(session.status, BrowserSessionStatus::Closed);
}

#[tokio::test]
async fn project_spaces_are_isolated_private_and_persisted() {
    let dir = test_dir();
    let storage = open_storage(&dir.path().join("data")).await;
    let engine = Arc::new(MockEngine::new());
    let profiles_root = dir.path().join("profiles");
    let manager = BrowserSpaceManager::new(
        storage.clone(),
        engine.clone(),
        BrowserSpaceConfig {
            profiles_root: profiles_root.clone(),
            max_sessions_per_space: 16,
            max_sessions_total: 64,
        },
    );

    let alpha = manager
        .ensure_project_space("proj-alpha", "Alpha", BrowserDisplayMode::Headful)
        .await
        .expect("alpha space");
    let alpha_again = manager
        .ensure_project_space("proj-alpha", "Alpha Renamed", BrowserDisplayMode::Headful)
        .await
        .expect("alpha reused");
    assert_eq!(alpha.space_id, alpha_again.space_id);
    assert_eq!(alpha.profile_dir_name, alpha_again.profile_dir_name);

    let beta = manager
        .ensure_project_space("proj-beta", "Beta", BrowserDisplayMode::Headful)
        .await
        .expect("beta space");
    assert_ne!(alpha.space_id, beta.space_id);
    assert_ne!(alpha.profile_dir_name, beta.profile_dir_name);

    let alpha_dir = manager.profile_dir(&alpha);
    let beta_dir = manager.profile_dir(&beta);
    assert_ne!(alpha_dir, beta_dir);
    assert!(alpha_dir.starts_with(&profiles_root));
    assert!(beta_dir.starts_with(&profiles_root));
    assert!(alpha_dir.is_dir());
    assert!(beta_dir.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let alpha_mode = std::fs::metadata(&alpha_dir)
            .expect("alpha dir metadata")
            .permissions()
            .mode()
            & 0o777;
        let beta_mode = std::fs::metadata(&beta_dir)
            .expect("beta dir metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(alpha_mode, 0o700);
        assert_eq!(beta_mode, 0o700);
    }

    let custom = manager
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("proj-alpha".to_owned()),
            name: "Explicit".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("custom space");
    assert_ne!(custom.space_id, alpha.space_id);
    assert!(custom.profile_dir_name.starts_with("space-"));
    assert!(manager.profile_dir(&custom).starts_with(&profiles_root));

    let runtime = manager.launch_space(&alpha).await.expect("launch space");
    assert_eq!(runtime.process_id, Some(4242));
    assert_eq!(runtime.display_mode, BrowserDisplayMode::Headful);
    assert_eq!(runtime.browser_version.as_deref(), Some("128.0.mock"));
    {
        let launched = engine.launched.lock_or_recover();
        assert_eq!(launched.len(), 1);
        assert_eq!(launched[0].profile_dir, alpha_dir);
        assert_eq!(launched[0].display_mode, BrowserDisplayMode::Headful);
    }
    let stored = manager.get_space(&alpha.space_id).await.expect("stored");
    assert_eq!(stored.status, BrowserSpaceStatus::Active);

    manager
        .stop_space(&alpha.space_id)
        .await
        .expect("stop space");
    let stopped = manager.get_space(&alpha.space_id).await.expect("stopped");
    assert_eq!(stopped.status, BrowserSpaceStatus::Closed);
    assert!(engine.stopped.lock().unwrap().contains(&alpha.space_id));

    let weird = manager
        .ensure_project_space("../escape", "Weird", BrowserDisplayMode::Headless)
        .await
        .expect("sanitized space");
    assert!(!weird.profile_dir_name.contains(".."));
    assert!(!weird.profile_dir_name.contains('/'));
    assert!(manager.profile_dir(&weird).starts_with(&profiles_root));
    let weird_dir = manager.profile_dir(&weird);
    manager
        .delete_space(&weird.space_id)
        .await
        .expect("delete space");
    assert!(!weird_dir.exists());
    assert!(matches!(
        manager.get_space(&weird.space_id).await,
        Err(BrowserError::NotFound(_))
    ));
}

async fn seed_browser_session(storage: &Storage, space_id: &str, session_id: &str) {
    let now = braid_core::now_ms();
    storage
        .upsert_browser_space(&BrowserSpace {
            space_id: space_id.to_owned(),
            name: "Lease Space".to_owned(),
            profile_dir_name: format!("profile-{space_id}"),
            display_mode: BrowserDisplayMode::Headful,
            status: BrowserSpaceStatus::Idle,
            created_at: now,
            updated_at: now,
            ..Default::default()
        })
        .await
        .expect("space row");
    storage
        .upsert_browser_session(&BrowserSession {
            session_id: session_id.to_owned(),
            space_id: space_id.to_owned(),
            url: "https://example.com".to_owned(),
            title: "Example".to_owned(),
            status: BrowserSessionStatus::Active,
            created_at: now,
            updated_at: now,
            ..Default::default()
        })
        .await
        .expect("session row");
}

#[tokio::test]
async fn lease_takeover_preempts_agents_and_queues_waiters() {
    let dir = test_dir();
    let storage = open_storage(&dir.path().join("data")).await;
    seed_browser_session(&storage, "space-lease", "session-lease").await;
    let session = "session-lease";
    let manager = BrowserLeaseManager::new(storage.clone(), LeaseConfig::default());
    let mut changes = manager.subscribe();

    let agent_a = manager
        .acquire(session, "agent-a", false, None)
        .await
        .expect("agent a acquires");
    assert!(!agent_a.queued);
    assert_eq!(agent_a.lease.fencing_token, 1);
    assert_eq!(agent_a.lease.owner_kind, LeaseOwnerKind::Agent);
    assert_eq!(agent_a.lease.status, LeaseStatus::Active);
    let now = braid_core::now_ms();
    assert!(manager.verify_fencing(session, 1, now).await.is_ok());
    assert!(matches!(
        manager.verify_fencing(session, 0, now).await,
        Err(BrowserError::ControlRevoked)
    ));

    let agent_b = manager
        .acquire(session, "agent-b", false, None)
        .await
        .expect("agent b queued");
    assert!(agent_b.queued);
    assert_eq!(agent_b.queue_position, Some(1));
    assert_eq!(agent_b.lease.fencing_token, 0);
    assert_eq!(manager.queue_position(session, "agent-b"), Some(1));
    assert!(matches!(
        manager
            .verify_fencing(session, agent_b.lease.fencing_token, now)
            .await,
        Err(BrowserError::ControlRevoked)
    ));
    while changes.try_recv().is_ok() {}

    let started = Instant::now();
    let human = manager
        .take_over_human(session, "operator", None)
        .await
        .expect("human takeover");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(100),
        "human takeover must be instant, took {elapsed:?}"
    );
    assert_eq!(human.fencing_token, 2);
    assert_eq!(human.owner_kind, LeaseOwnerKind::Human);
    assert_eq!(human.owner_id, "operator");

    let change = tokio::time::timeout(Duration::from_millis(200), changes.recv())
        .await
        .expect("lease change broadcast")
        .expect("lease change received");
    assert_eq!(change.session_id, session);
    assert_eq!(change.lease.expect("lease payload").fencing_token, 2);

    assert!(matches!(
        manager
            .verify_fencing(session, 1, braid_core::now_ms())
            .await,
        Err(BrowserError::ControlRevoked)
    ));
    assert!(matches!(
        manager.release(session, Some("agent-a"), Some(1)).await,
        Err(BrowserError::ControlRevoked)
    ));
    assert_eq!(
        manager
            .get_lease(session)
            .await
            .expect("lease lookup")
            .expect("lease exists")
            .owner_kind,
        LeaseOwnerKind::Human
    );

    let released = manager
        .release(session, Some("operator"), Some(2))
        .await
        .expect("human release")
        .expect("released lease");
    assert_eq!(released.status, LeaseStatus::Released);
    assert_eq!(released.fencing_token, 3);

    let promoted = manager
        .get_lease(session)
        .await
        .expect("lease lookup")
        .expect("promoted lease");
    assert_eq!(promoted.owner_kind, LeaseOwnerKind::Agent);
    assert_eq!(promoted.owner_id, "agent-b");
    assert_eq!(promoted.status, LeaseStatus::Active);
    assert_eq!(promoted.fencing_token, 4);

    let agent_b_again = manager
        .acquire(session, "agent-b", false, None)
        .await
        .expect("agent b reclaims");
    assert!(!agent_b_again.queued);
    assert_eq!(agent_b_again.lease.fencing_token, 4);
    assert!(matches!(
        manager
            .verify_fencing(session, 2, braid_core::now_ms())
            .await,
        Err(BrowserError::ControlRevoked)
    ));
}

#[tokio::test]
async fn lease_extend_slides_deadline_without_rotating_fencing_token() {
    let dir = test_dir();
    let storage = open_storage(&dir.path().join("data")).await;
    seed_browser_session(&storage, "space-extend", "session-extend").await;
    let session = "session-extend";
    let manager = BrowserLeaseManager::new(storage.clone(), LeaseConfig::default());

    let first = manager
        .acquire(session, "agent-a", false, Some(100))
        .await
        .expect("initial acquire");
    assert_eq!(first.lease.fencing_token, 1);
    let expires_before = first.lease.expires_at;
    tokio::time::sleep(Duration::from_millis(15)).await;

    let extended = manager
        .extend(session, first.lease.fencing_token)
        .await
        .expect("extend active lease");
    assert_eq!(extended.fencing_token, first.lease.fencing_token);
    assert_eq!(extended.lease_id, first.lease.lease_id);
    assert_eq!(extended.owner_id, "agent-a");
    assert!(extended.expires_at > expires_before);
    assert!(
        manager
            .verify_fencing(session, first.lease.fencing_token, braid_core::now_ms())
            .await
            .is_ok(),
        "sliding extension must keep the same fencing token valid"
    );
    assert!(matches!(
        manager.extend(session, 0).await,
        Err(BrowserError::ControlRevoked)
    ));
}

#[tokio::test]
async fn lease_renewal_expiry_and_revocation_advance_fencing_token() {
    let dir = test_dir();
    let storage = open_storage(&dir.path().join("data")).await;
    seed_browser_session(&storage, "space-renew", "session-renew").await;
    let session = "session-renew";
    let manager = BrowserLeaseManager::new(storage.clone(), LeaseConfig::default());

    let first = manager
        .acquire(session, "agent-a", false, Some(500))
        .await
        .expect("initial acquire");
    assert_eq!(first.lease.fencing_token, 1);
    let expires_before = first.lease.expires_at;
    assert!(expires_before > braid_core::now_ms());

    let renewed = manager
        .renew(session, 1, Some(5_000))
        .await
        .expect("renew lease");
    assert_eq!(renewed.fencing_token, 2);
    assert_eq!(renewed.lease_id, first.lease.lease_id);
    assert_eq!(renewed.owner_id, "agent-a");
    assert!(renewed.expires_at > expires_before);
    assert!(matches!(
        manager
            .verify_fencing(session, 1, braid_core::now_ms())
            .await,
        Err(BrowserError::ControlRevoked)
    ));
    assert!(
        manager
            .verify_fencing(session, 2, braid_core::now_ms())
            .await
            .is_ok()
    );
    assert!(matches!(
        manager
            .verify_fencing(session, 2, braid_core::now_ms() + 60_000)
            .await,
        Err(BrowserError::ControlRevoked)
    ));

    let short = manager
        .renew(session, 2, Some(1))
        .await
        .expect("short renewal");
    assert_eq!(short.fencing_token, 3);
    tokio::time::sleep(Duration::from_millis(25)).await;
    let expired = manager
        .expire_if_due(session)
        .await
        .expect("expire due")
        .expect("expired lease");
    assert_eq!(expired.status, LeaseStatus::Expired);
    assert_eq!(expired.fencing_token, 4);
    assert!(matches!(
        manager
            .verify_fencing(session, 3, braid_core::now_ms())
            .await,
        Err(BrowserError::ControlRevoked)
    ));

    let agent_c = manager
        .acquire(session, "agent-c", false, None)
        .await
        .expect("agent c acquires expired lease");
    assert_eq!(agent_c.lease.fencing_token, 5);
    assert_eq!(agent_c.lease.owner_kind, LeaseOwnerKind::Agent);

    let revoked = manager
        .revoke_for_session_close(session)
        .await
        .expect("revoke on close")
        .expect("revoked lease");
    assert_eq!(revoked.status, LeaseStatus::Revoked);
    assert_eq!(revoked.fencing_token, 6);
    assert!(matches!(
        manager
            .verify_fencing(session, 5, braid_core::now_ms())
            .await,
        Err(BrowserError::ControlRevoked)
    ));

    let agent_d = manager
        .acquire(session, "agent-d", true, None)
        .await
        .expect("agent d acquires after revoke");
    assert_eq!(agent_d.lease.fencing_token, 7);
    assert_eq!(agent_d.lease.owner_id, "agent-d");
}

#[tokio::test]
async fn session_manager_enforces_quota_and_syncs_engine_close_events() {
    let dir = test_dir();
    let storage = open_storage(&dir.path().join("data")).await;
    let now = braid_core::now_ms();
    storage
        .upsert_browser_space(&BrowserSpace {
            space_id: "space-sessions".to_owned(),
            name: "Sessions".to_owned(),
            profile_dir_name: "profile-sessions".to_owned(),
            display_mode: BrowserDisplayMode::Headful,
            status: BrowserSpaceStatus::Idle,
            created_at: now,
            updated_at: now,
            ..Default::default()
        })
        .await
        .expect("space row");
    let engine = Arc::new(MockEngine::new());
    let manager = BrowserSessionManager::new(
        storage.clone(),
        engine.clone(),
        BrowserSessionConfig {
            max_sessions_per_space: 1,
            max_sessions_total: 2,
        },
    );
    let request = OpenBrowserSessionRequest {
        space_id: "space-sessions".to_owned(),
        thread_id: Some("thread-1".to_owned()),
        url: Some("https://example.com".to_owned()),
    };
    let first = manager.open_session(&request).await.expect("first session");
    assert_eq!(first.status, BrowserSessionStatus::Active);
    assert_eq!(first.thread_id.as_deref(), Some("thread-1"));
    assert!(
        manager
            .get_session(&first.session_id)
            .await
            .expect("persisted session")
            .target_id
            .is_some()
    );

    let second = manager.open_session(&request).await;
    assert!(matches!(
        second,
        Err(BrowserError::ResourceLimitExceeded(_))
    ));

    manager
        .close_session(&first.session_id)
        .await
        .expect("close session");
    let closed = manager
        .get_session(&first.session_id)
        .await
        .expect("closed session row");
    assert_eq!(closed.status, BrowserSessionStatus::Closed);

    let event_session = manager.open_session(&request).await.expect("event session");
    let lease_manager = BrowserLeaseManager::new(storage.clone(), LeaseConfig::default());
    let lease = lease_manager
        .acquire(&event_session.session_id, "agent-x", false, None)
        .await
        .expect("lease for event session");
    assert_eq!(lease.lease.owner_kind, LeaseOwnerKind::Agent);

    engine.emit(EngineEvent::SessionClosed {
        session_id: event_session.session_id.clone(),
        space_id: "space-sessions".to_owned(),
        crashed: true,
    });
    let mut crashed = false;
    for _ in 0..100 {
        let session = manager
            .get_session(&event_session.session_id)
            .await
            .expect("session still stored");
        if session.status == BrowserSessionStatus::Crashed {
            crashed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(crashed, "engine close event must mark session crashed");
    let revoked = lease_manager
        .get_lease(&event_session.session_id)
        .await
        .expect("lease lookup")
        .expect("lease row");
    assert_eq!(revoked.status, LeaseStatus::Revoked);
}

#[tokio::test]
async fn screencast_binary_frame_matches_wire_header() {
    let config = ScreencastConfig {
        max_width: 1280,
        max_height: 800,
        dpr_x100: 200,
        max_fps: 15,
        quality: 82,
    };
    assert_eq!(SCREENCAST_MAX_FRAMES_IN_FLIGHT, 3);
    let payload = [0xABu8, 0xCD, 0xEF, 0x01];
    let bytes = build_screencast_frame(
        42,
        &config,
        2560,
        1600,
        SCREENCAST_FRAME_FORMAT_JPEG,
        &payload,
    );
    assert_eq!(bytes.len(), SCREENCAST_FRAME_HEADER_LEN + payload.len());
    let header = ScreencastFrameHeader::decode(&bytes).expect("valid header");
    assert_eq!(header.magic, SCREENCAST_FRAME_MAGIC);
    assert_eq!(header.version, SCREENCAST_FRAME_VERSION);
    assert_eq!(header.flags, SCREENCAST_FRAME_FLAG_KEYFRAME);
    assert_eq!(header.seq, 42);
    assert_eq!(header.width, 2560);
    assert_eq!(header.height, 1600);
    assert_eq!(header.dpr_x100, 200);
    assert_eq!(header.format, SCREENCAST_FRAME_FORMAT_JPEG);
    assert_eq!(header.payload_len, payload.len() as u32);
    assert_eq!(&bytes[SCREENCAST_FRAME_HEADER_LEN..], payload);

    let webp = ScreencastFrameHeader {
        magic: SCREENCAST_FRAME_MAGIC,
        version: SCREENCAST_FRAME_VERSION,
        flags: 0,
        seq: 7,
        width: 10,
        height: 20,
        dpr_x100: 150,
        format: SCREENCAST_FRAME_FORMAT_WEBP,
        payload_len: 5,
    };
    let encoded = webp.encode();
    assert_eq!(encoded.len(), SCREENCAST_FRAME_HEADER_LEN);
    assert_eq!(ScreencastFrameHeader::decode(&encoded), Some(webp));
    assert_eq!(ScreencastFrameHeader::decode(&encoded[..28]), None);
    let mut bad_magic = encoded;
    bad_magic[0] = b'X';
    assert_eq!(ScreencastFrameHeader::decode(&bad_magic), None);
    let mut bad_version = encoded;
    bad_version[4] = 9;
    assert_eq!(ScreencastFrameHeader::decode(&bad_version), None);
}

#[tokio::test]
async fn chromium_engine_args_and_error_paths_are_safe() {
    let profile = PathBuf::from("/tmp/braid-profile-test");
    let headful = ChromiumEngine::build_launch_args(&profile, BrowserDisplayMode::Headful);
    assert!(headful.iter().any(|arg| arg == "--remote-debugging-pipe"));
    assert!(!headful.iter().any(|arg| arg == "--remote-allow-origins=*"));
    assert!(headful.iter().any(|arg| arg == "--password-store=basic"));
    assert!(headful.iter().any(|arg| arg == "--use-mock-keychain"));
    assert!(
        headful
            .iter()
            .any(|arg| arg == "--disable-search-engine-choice-screen")
    );
    assert!(headful.iter().any(|arg| arg == "--disable-sync"));
    assert!(
        headful
            .iter()
            .any(|arg| arg == &format!("--user-data-dir={}", profile.display()))
    );
    assert!(!headful.iter().any(|arg| arg == "--headless=new"));
    assert!(
        !headful
            .iter()
            .any(|arg| arg == "--app" || arg.starts_with("--app="))
    );
    assert!(
        !headful
            .iter()
            .any(|arg| arg.starts_with("--remote-debugging-port"))
    );

    let headless = ChromiumEngine::build_launch_args(&profile, BrowserDisplayMode::Headless);
    assert!(headless.iter().any(|arg| arg == "--headless=new"));
    assert!(
        headless
            .iter()
            .any(|arg| arg == "--force-device-scale-factor=3")
    );
    assert!(!headless.iter().any(|arg| arg == "--app"));

    let engine = ChromiumEngine::new(ChromiumEngineConfig::default());
    assert_eq!(engine.name(), "chromium");
    assert_eq!(engine.config().engine_name, "chromium");
    let capabilities = engine.capabilities();
    assert!(capabilities.supports_browser);
    assert!(capabilities.supports_browser_screencast);
    assert!(capabilities.supports_browser_downloads);
    assert!(capabilities.supports_cft_download);
    assert!(capabilities.supports_browser_devtools);

    assert!(matches!(
        engine.open_native_window("missing-session").await,
        Err(BrowserError::NotFound(_))
    ));
    assert!(matches!(
        engine
            .start_screencast("missing-session", &ScreencastConfig::default())
            .await,
        Err(BrowserError::NotFound(_))
    ));
    assert!(!engine.health("missing-space").await.expect("health"));
    assert!(engine.subscribe_events().is_some());
    assert!(matches!(
        engine
            .reconfigure_screencast("missing-session", &ScreencastConfig::default())
            .await,
        Err(BrowserError::NotFound(_))
    ));

    let policy = BrowserPolicy::default();
    assert_eq!(policy.default_read, PolicyDecision::Allow);

    assert!(!ChromiumEngineConfig::default().loopback_cdp);
    let mut loopback = ChromiumEngine::build_launch_args(&profile, BrowserDisplayMode::Headful);
    ChromiumEngine::apply_loopback_cdp_args(&mut loopback);
    assert!(!loopback.iter().any(|arg| arg == "--remote-debugging-pipe"));
    assert!(
        loopback
            .iter()
            .any(|arg| arg == "--remote-debugging-port=0")
    );
    assert!(loopback.iter().any(|arg| arg == "--remote-allow-origins=*"));

    let mut proxied = ChromiumEngine::build_launch_args(&profile, BrowserDisplayMode::Headful);
    ChromiumEngine::append_launch_overrides(
        &mut proxied,
        &[
            "--no-proxy-server".to_owned(),
            "--proxy-server=http://evil.example:1".to_owned(),
            "--proxy-bypass-list=*".to_owned(),
            "--disable-quic".to_owned(),
            "--window-size=1200,800".to_owned(),
        ],
        Some(&BrowserProxyConfig {
            relay_url: "http://127.0.0.1:45123".to_owned(),
        }),
    );
    assert!(
        proxied
            .iter()
            .any(|arg| arg == "--proxy-server=http://127.0.0.1:45123")
    );
    assert!(
        proxied
            .iter()
            .any(|arg| arg == "--proxy-bypass-list=localhost;127.0.0.1;[::1]")
    );
    assert!(proxied.iter().any(|arg| arg == "--disable-quic"));
    assert!(proxied.iter().any(|arg| arg == "--window-size=1200,800"));
    assert!(!proxied.iter().any(|arg| arg == "--no-proxy-server"));
    assert!(!proxied.iter().any(|arg| arg == "--proxy-bypass-list=*"));
    assert!(
        !proxied
            .iter()
            .any(|arg| arg == "--proxy-server=http://evil.example:1")
    );
}

#[tokio::test]
async fn default_engine_find_zoom_history_methods_and_chromium_missing_session() {
    let mock = MockEngine::new();
    assert!(matches!(
        mock.find_in_page("session-1", "needle", true, false).await,
        Err(BrowserError::Unsupported(_))
    ));
    assert!(matches!(
        mock.set_zoom("session-1", 150).await,
        Err(BrowserError::Unsupported(_))
    ));
    assert_eq!(
        mock.navigation_state("session-1").await.expect("state"),
        (false, false, 100)
    );

    let chromium = ChromiumEngine::new(ChromiumEngineConfig::default());
    assert!(matches!(
        chromium
            .find_in_page("missing-session", "needle", true, false)
            .await,
        Err(BrowserError::NotFound(_))
    ));
    assert!(matches!(
        chromium.set_zoom("missing-session", 150).await,
        Err(BrowserError::NotFound(_))
    ));
    assert!(matches!(
        chromium.navigation_state("missing-session").await,
        Err(BrowserError::NotFound(_))
    ));
}
