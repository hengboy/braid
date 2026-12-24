use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use braid_browser::{
    BrowserDiscovery, BrowserDiscoveryConfig, BrowserEngine, BrowserLaunchConfig,
    BrowserSandboxConfig, BrowserService, BrowserServiceConfig, BrowserSpaceConfig, ChromiumEngine,
    ChromiumEngineConfig, ScreencastConfig, SnapshotRequest,
};
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::browser::{
    BrowserActRequest, BrowserActionKind, BrowserAppearanceMode, BrowserDisplayMode,
    BrowserFindRequest, BrowserPolicy, BrowserSpace, BrowserSpaceStatus, BrowserUploadStageRequest,
    BrowserUploadSubmitRequest, BrowserViewportRequest, BrowserWaitRequest, BrowserZoomRequest,
    CreateBrowserSpaceRequest, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn find_chrome() -> Option<PathBuf> {
    let candidates = [
        std::env::var("BRAID_TEST_CHROME_PATH").ok(),
        Some("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".to_owned()),
        Some("/Applications/Chromium.app/Contents/MacOS/Chromium".to_owned()),
        Some("/usr/bin/google-chrome".to_owned()),
        Some("/usr/bin/chromium".to_owned()),
        Some("/usr/bin/chromium-browser".to_owned()),
    ];
    candidates
        .into_iter()
        .flatten()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

struct TestService {
    _dir: tempfile::TempDir,
    service: Arc<BrowserService>,
}

async fn build_service(dir: &std::path::Path, chrome: &std::path::Path) -> Arc<BrowserService> {
    let storage = Storage::open(StorageConfig {
        data_dir: dir.join("data"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(3600),
    })
    .await
    .expect("storage");
    let engine = ChromiumEngine::new(ChromiumEngineConfig {
        executable_path: Some(chrome.to_path_buf()),
        ..ChromiumEngineConfig::default()
    });
    let discovery = BrowserDiscovery::new(BrowserDiscoveryConfig {
        custom_path: Some(chrome.to_path_buf()),
        cft_root: dir.join("cft"),
    });
    Arc::new(BrowserService::new(
        storage,
        Arc::new(engine),
        discovery,
        BrowserServiceConfig {
            spaces: BrowserSpaceConfig {
                profiles_root: dir.join("profiles"),
                ..Default::default()
            },
            sandbox: BrowserSandboxConfig {
                root: dir.join("sandbox"),
                ..Default::default()
            },
            ..Default::default()
        },
    ))
}

async fn start_service() -> Option<TestService> {
    let chrome = find_chrome()?;
    let dir = tempfile::tempdir().expect("tmp");
    let service = build_service(dir.path(), &chrome).await;
    Some(TestService { _dir: dir, service })
}

async fn open_allowed_session(
    service: &BrowserService,
    port: u16,
) -> braid_protocol::browser::BrowserSession {
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("p".to_owned()),
            name: "real-chromium".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: Some(BrowserPolicy {
                default_read: PolicyDecision::Allow,
                default_execute: PolicyDecision::Allow,
                default_download: PolicyDecision::Allow,
                default_upload: PolicyDecision::Allow,
                allowed_origins: vec![format!("http://127.0.0.1:{port}")],
                allowed_localhost_ports: vec![port],
                ..Default::default()
            }),
        })
        .await
        .expect("space")
        .space;
    service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id,
            thread_id: None,
            url: Some("about:blank".to_owned()),
        })
        .await
        .expect("session")
}

async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
            let mut lines = head.lines();
            let first = lines.next()?;
            let mut parts = first.split_whitespace();
            let method = parts.next()?.to_owned();
            let path = parts.next()?.to_owned();
            return Some((method, path));
        }
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn respond(
    stream: &mut tokio::net::TcpStream,
    method: &str,
    status: &str,
    headers: &[(&str, &str)],
    body: &str,
) {
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (key, value) in headers {
        response.push_str(&format!("{key}: {value}\r\n"));
    }
    response.push_str("\r\n");
    if method != "HEAD" {
        response.push_str(body);
    }
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn spawn_server<F>(handler: F) -> u16
where
    F: Fn(String, String) -> (String, Vec<(String, String)>, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().unwrap().port();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let Some((method, path)) = read_request(&mut stream).await else {
                    return;
                };
                let (status, headers, body) = handler(method.clone(), path);
                let header_refs: Vec<(&str, &str)> = headers
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str()))
                    .collect();
                respond(&mut stream, &method, &status, &header_refs, &body).await;
            });
        }
    });
    port
}

fn find_node<'a>(
    snapshot: &'a braid_protocol::browser::BrowserSnapshot,
    needle: &str,
) -> Option<&'a braid_protocol::browser::BrowserSnapshotNode> {
    snapshot.nodes.iter().find(|node| {
        node.visible
            && node.width > 0.0
            && node.height > 0.0
            && node
                .name
                .to_ascii_lowercase()
                .contains(&needle.to_ascii_lowercase())
    })
}

async fn wait_for_text(
    service: &BrowserService,
    session_id: &str,
    needle: &str,
    timeout_ms: u64,
) -> bool {
    service
        .wait(
            session_id,
            &BrowserWaitRequest {
                snapshot_id: None,
                wait_for: needle.to_owned(),
                timeout_ms: Some(timeout_ms),
            },
        )
        .await
        .map(|response| response.matched)
        .unwrap_or(false)
}

async fn redirect_fixture_servers() -> (u16, u16) {
    let secret_port = spawn_server(|_method, path| {
        let body = if path == "/secret" {
            "TOPSECRET"
        } else {
            "root"
        };
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body.to_owned(),
        )
    })
    .await;
    let main_port = spawn_server(move |method, path| match path.as_str() {
        "/direct" => (
            "302 Found".to_owned(),
            vec![(
                "Location".to_owned(),
                format!("http://127.0.0.1:{secret_port}/secret"),
            )],
            String::new(),
        ),
        "/start" => (
            "302 Found".to_owned(),
            vec![("Location".to_owned(), "/hop".to_owned())],
            String::new(),
        ),
        "/hop" => (
            "302 Found".to_owned(),
            vec![(
                "Location".to_owned(),
                format!("http://127.0.0.1:{secret_port}/secret"),
            )],
            String::new(),
        ),
        "/nohead" if method == "HEAD" => (
            "405 Method Not Allowed".to_owned(),
            vec![("Content-Type".to_owned(), "text/plain".to_owned())],
            "no head".to_owned(),
        ),
        "/nohead" => (
            "302 Found".to_owned(),
            vec![(
                "Location".to_owned(),
                format!("http://127.0.0.1:{secret_port}/secret"),
            )],
            String::new(),
        ),
        _ => (
            "404 Not Found".to_owned(),
            vec![("Content-Type".to_owned(), "text/plain".to_owned())],
            "not found".to_owned(),
        ),
    })
    .await;
    (main_port, secret_port)
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_single_hop_redirect_is_allowed() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let (main_port, secret_port) = redirect_fixture_servers().await;
    let session = open_allowed_session(&rig.service, main_port).await;
    let direct = rig
        .service
        .navigate_agent(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{main_port}/direct"),
            },
            "test-agent",
        )
        .await
        .expect("single redirect into another loopback port must be allowed");
    assert!(
        direct
            .session
            .url
            .contains(&format!("127.0.0.1:{secret_port}/secret")),
        "single redirect should land on the target, got {}",
        direct.session.url
    );
    rig.service.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_redirect_chain_is_allowed() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let (main_port, secret_port) = redirect_fixture_servers().await;
    let session = open_allowed_session(&rig.service, main_port).await;
    let chain = rig
        .service
        .navigate_agent(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{main_port}/start"),
            },
            "test-agent",
        )
        .await
        .expect("redirect chain into another loopback port must be allowed");
    assert!(
        chain
            .session
            .url
            .contains(&format!("127.0.0.1:{secret_port}/secret")),
        "redirect chain should land on the target, got {}",
        chain.session.url
    );
    rig.service.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_head_unavailable_redirect_is_allowed() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let (main_port, secret_port) = redirect_fixture_servers().await;
    let session = open_allowed_session(&rig.service, main_port).await;
    let nohead = rig
        .service
        .navigate_agent(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{main_port}/nohead"),
            },
            "test-agent",
        )
        .await
        .expect("GET redirect when HEAD probe is unavailable must be allowed");
    assert!(
        nohead
            .session
            .url
            .contains(&format!("127.0.0.1:{secret_port}/secret")),
        "GET redirect should land on the target, got {}",
        nohead.session.url
    );
    rig.service.shutdown().await;
}

async fn fresh_snapshot(
    service: &BrowserService,
    session_id: &str,
) -> braid_protocol::browser::BrowserSnapshot {
    service
        .snapshot(session_id, &SnapshotRequest::default())
        .await
        .expect("snapshot")
        .snapshot
}

async fn act_named(
    service: &BrowserService,
    session_id: &str,
    fencing_token: u64,
    name: &str,
    kind: BrowserActionKind,
    configure: impl FnOnce(&mut BrowserActRequest),
) {
    let snapshot = fresh_snapshot(service, session_id).await;
    let node = find_node(&snapshot, name).unwrap_or_else(|| panic!("node {name:?} not found"));
    let mut request = BrowserActRequest {
        fencing_token,
        snapshot_id: snapshot.snapshot_id.clone(),
        node_ref: node.node_ref.clone(),
        kind,
        ..Default::default()
    };
    configure(&mut request);
    service
        .act(session_id, &request)
        .await
        .unwrap_or_else(|error| panic!("action {kind:?} on {name:?} failed: {error:?}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_actions_snapshot_wait_and_stale_refs() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let page = r#"<!doctype html><html><head><title>Actions</title></head><body>
<button id="btn" onclick="document.getElementById('status').textContent='clicked'">Click Me</button>
<button id="dbl" ondblclick="document.getElementById('status').textContent='double'">Double Me</button>
<input id="name" aria-label="Name" />
<select id="sel" aria-label="Choice" onchange="document.getElementById('status').textContent='selected '+this.value">
<option value="a">Alpha</option><option value="b">Beta</option></select>
<button id="hover" onmouseover="document.getElementById('status').textContent='hovered'">Hover Me</button>
<button id="drag" onmousedown="document.getElementById('status').textContent='dragged'">Drag Me</button>
<div id="status">idle</div>
<div style="height:2000px"></div>
</body></html>"#;
    let port = spawn_server(move |_method, _path| {
        (
            "200 OK".to_owned(),
            vec![(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )],
            page.to_owned(),
        )
    })
    .await;
    let session = open_allowed_session(&rig.service, port).await;
    rig.service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{port}/page"),
            },
        )
        .await
        .expect("navigate");

    assert!(
        wait_for_text(&rig.service, &session.session_id, "Click Me", 5_000).await,
        "wait should observe the rendered page"
    );
    let missing = rig
        .service
        .wait(
            &session.session_id,
            &BrowserWaitRequest {
                snapshot_id: None,
                wait_for: "text:not-there-anywhere".to_owned(),
                timeout_ms: Some(200),
            },
        )
        .await
        .expect("wait timeout response");
    assert!(!missing.matched);

    let lease = rig
        .service
        .acquire_control(&session.session_id, "agent", false, Some(60_000))
        .await
        .expect("lease")
        .lease
        .expect("lease present");
    let token = lease.fencing_token;

    act_named(
        &rig.service,
        &session.session_id,
        token,
        "Click Me",
        BrowserActionKind::Click,
        |_| {},
    )
    .await;
    assert!(wait_for_text(&rig.service, &session.session_id, "clicked", 3_000).await);

    act_named(
        &rig.service,
        &session.session_id,
        token,
        "Double Me",
        BrowserActionKind::DblClick,
        |_| {},
    )
    .await;
    assert!(wait_for_text(&rig.service, &session.session_id, "double", 3_000).await);

    act_named(
        &rig.service,
        &session.session_id,
        token,
        "Hover Me",
        BrowserActionKind::Hover,
        |_| {},
    )
    .await;
    let hover_ok = wait_for_text(&rig.service, &session.session_id, "hovered", 3_000).await;
    if !hover_ok {
        let debug_snapshot = fresh_snapshot(&rig.service, &session.session_id).await;
        eprintln!(
            "after hover text={:?} nodes={:?}",
            debug_snapshot.text_excerpt,
            debug_snapshot
                .nodes
                .iter()
                .map(|n| (&n.name, &n.role, n.x, n.y, n.width, n.height))
                .collect::<Vec<_>>()
        );
    }
    assert!(hover_ok, "hover did not change status");

    act_named(
        &rig.service,
        &session.session_id,
        token,
        "Choice",
        BrowserActionKind::Select,
        |request| request.select_values = vec!["b".to_owned()],
    )
    .await;
    assert!(wait_for_text(&rig.service, &session.session_id, "selected b", 3_000).await);

    act_named(
        &rig.service,
        &session.session_id,
        token,
        "Name",
        BrowserActionKind::Click,
        |_| {},
    )
    .await;
    let typing_snapshot = fresh_snapshot(&rig.service, &session.session_id).await;
    rig.service
        .act(
            &session.session_id,
            &BrowserActRequest {
                fencing_token: token,
                snapshot_id: typing_snapshot.snapshot_id,
                kind: BrowserActionKind::Type,
                text: Some("hello-real-browser".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("type");
    let after_type = fresh_snapshot(&rig.service, &session.session_id).await;
    assert!(
        serde_json::to_string(&after_type)
            .unwrap_or_default()
            .contains("hello-real-browser"),
        "typed text should appear in the snapshot"
    );

    act_named(
        &rig.service,
        &session.session_id,
        token,
        "Drag Me",
        BrowserActionKind::Drag,
        |request| {
            request.delta_x = Some(40.0);
            request.delta_y = Some(10.0);
        },
    )
    .await;
    assert!(wait_for_text(&rig.service, &session.session_id, "dragged", 3_000).await);

    let scroll_snapshot = fresh_snapshot(&rig.service, &session.session_id).await;
    rig.service
        .act(
            &session.session_id,
            &BrowserActRequest {
                fencing_token: token,
                snapshot_id: scroll_snapshot.snapshot_id,
                kind: BrowserActionKind::Scroll,
                x: Some(200.0),
                y: Some(200.0),
                delta_y: Some(600.0),
                ..Default::default()
            },
        )
        .await
        .expect("scroll");

    let stale_snapshot = fresh_snapshot(&rig.service, &session.session_id).await;
    let stale_node = find_node(&stale_snapshot, "Click Me").expect("click node");
    let stale = rig
        .service
        .act(
            &session.session_id,
            &BrowserActRequest {
                fencing_token: token,
                snapshot_id: "stale-snapshot-id".to_owned(),
                node_ref: stale_node.node_ref.clone(),
                kind: BrowserActionKind::Click,
                ..Default::default()
            },
        )
        .await;
    assert!(
        matches!(stale, Err(braid_browser::BrowserError::StaleSnapshot)),
        "stale snapshot must be rejected, got {stale:?}"
    );
    rig.service.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_find_zoom_viewport_and_appearance() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let page = r#"<!doctype html><html><head><title>Tools</title>
<meta name="viewport" content="width=device-width, initial-scale=1"></head><body>
<p>needle one</p><p>needle two</p>
<script>
function update() {
  document.title = 'T w' + window.innerWidth + ' h' + window.innerHeight +
    ' d' + window.devicePixelRatio + ' ' +
    (window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
}
update();
window.addEventListener('resize', update);
window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', update);
</script>
</body></html>"#;
    let port = spawn_server(move |_method, _path| {
        (
            "200 OK".to_owned(),
            vec![(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )],
            page.to_owned(),
        )
    })
    .await;
    let session = open_allowed_session(&rig.service, port).await;
    rig.service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{port}/tools"),
            },
        )
        .await
        .expect("navigate");
    assert!(wait_for_text(&rig.service, &session.session_id, "T w", 5_000).await);

    let found = rig
        .service
        .find_in_page(
            &session.session_id,
            &BrowserFindRequest {
                text: "needle".to_owned(),
                forward: true,
                find_next: false,
            },
        )
        .await
        .expect("find");
    assert_eq!(found.matches_count, 2, "find must report both matches");
    assert_eq!(found.active_match_ordinal, 1);
    let second = rig
        .service
        .find_in_page(
            &session.session_id,
            &BrowserFindRequest {
                text: "needle".to_owned(),
                forward: true,
                find_next: true,
            },
        )
        .await
        .expect("find next");
    assert_eq!(second.active_match_ordinal, 2);

    let zoom = rig
        .service
        .set_zoom(&session.session_id, &BrowserZoomRequest { percent: 150 })
        .await
        .expect("zoom");
    assert_eq!(zoom.percent, 150);
    let state = rig
        .service
        .history_state(&session.session_id)
        .await
        .expect("history state");
    assert_eq!(state.zoom_percent, 150);
    let clamped = rig
        .service
        .set_zoom(&session.session_id, &BrowserZoomRequest { percent: 5 })
        .await
        .expect("zoom clamp");
    assert_eq!(clamped.percent, 25);
    let _ = rig
        .service
        .set_zoom(&session.session_id, &BrowserZoomRequest { percent: 100 })
        .await
        .expect("zoom reset");

    rig.service
        .set_viewport(
            &session.session_id,
            &BrowserViewportRequest {
                width: 390,
                height: 844,
                dpr_x100: Some(200),
                mobile: true,
                touch: true,
                reset: false,
            },
        )
        .await
        .expect("viewport");
    assert!(
        wait_for_text(&rig.service, &session.session_id, "w390", 3_000).await,
        "viewport emulation must change the rendered viewport size"
    );
    assert!(
        wait_for_text(&rig.service, &session.session_id, "d2", 3_000).await,
        "viewport emulation must apply devicePixelRatio"
    );

    rig.service
        .set_appearance(&session.session_id, BrowserAppearanceMode::Dark)
        .await
        .expect("dark appearance");
    assert!(
        wait_for_text(&rig.service, &session.session_id, "dark", 3_000).await,
        "dark appearance must apply prefers-color-scheme"
    );
    rig.service
        .set_appearance(&session.session_id, BrowserAppearanceMode::Light)
        .await
        .expect("light appearance");
    assert!(wait_for_text(&rig.service, &session.session_id, "light", 3_000).await);

    rig.service
        .set_viewport(
            &session.session_id,
            &BrowserViewportRequest {
                reset: true,
                ..Default::default()
            },
        )
        .await
        .expect("viewport reset");
    rig.service.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_upload_download_sandbox_roundtrip() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let page = r#"<!doctype html><html><head><title>Upload</title></head><body>
<input id="file" type="file" onchange="document.getElementById('picked').textContent = this.files[0] ? this.files[0].name : 'none'">
<div id="picked">none</div>
</body></html>"#;
    let port = spawn_server(move |method, path| match path.as_str() {
        "/report.txt" => (
            "200 OK".to_owned(),
            vec![
                ("Content-Type".to_owned(), "text/plain".to_owned()),
                (
                    "Content-Disposition".to_owned(),
                    "attachment; filename=\"report.txt\"".to_owned(),
                ),
            ],
            if method == "HEAD" {
                String::new()
            } else {
                "hello-download".to_owned()
            },
        ),
        "/evil.exe" => (
            "200 OK".to_owned(),
            vec![
                (
                    "Content-Type".to_owned(),
                    "application/octet-stream".to_owned(),
                ),
                (
                    "Content-Disposition".to_owned(),
                    "attachment; filename=\"evil.exe\"".to_owned(),
                ),
            ],
            String::new(),
        ),
        _ => (
            "200 OK".to_owned(),
            vec![(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )],
            page.to_owned(),
        ),
    })
    .await;
    let session = open_allowed_session(&rig.service, port).await;
    rig.service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{port}/page"),
            },
        )
        .await
        .expect("navigate");
    assert!(wait_for_text(&rig.service, &session.session_id, "Upload", 5_000).await);

    let source_path = rig._dir.path().join("source-upload.txt");
    tokio::fs::write(&source_path, b"upload-body")
        .await
        .expect("write upload source");
    let staged = rig
        .service
        .stage_upload(
            &session.session_id,
            &BrowserUploadStageRequest {
                filename: "upload.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source_path.display().to_string(),
            },
        )
        .await
        .expect("stage upload")
        .files
        .remove(0);
    assert!(PathBuf::from(&staged.sandbox_path).is_file());

    let lease = rig
        .service
        .acquire_control(&session.session_id, "agent", false, Some(60_000))
        .await
        .expect("lease")
        .lease
        .expect("lease present");
    let staged_id = staged.staged_file_id.clone();
    let submit_request = BrowserUploadSubmitRequest {
        staged_file_ids: vec![staged_id],
        fencing_token: lease.fencing_token,
    };
    let submitted = rig
        .service
        .submit_upload(&session.session_id, &submit_request)
        .await
        .expect("upload submit without approval");
    assert!(submitted.approval_id.is_none());
    assert!(
        wait_for_text(&rig.service, &session.session_id, "upload.txt", 5_000).await,
        "file input must receive the staged upload"
    );

    rig.service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{port}/report.txt"),
            },
        )
        .await
        .ok();
    let mut completed = None;
    for _ in 0..200 {
        let downloads = rig
            .service
            .list_downloads(&session.session_id, 20)
            .await
            .expect("downloads")
            .downloads;
        if let Some(download) = downloads.into_iter().find(|download| {
            download.status == braid_protocol::browser::BrowserDownloadStatus::Completed
        }) {
            completed = Some(download);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let completed = completed.expect("download should complete");
    assert_eq!(completed.filename, "report.txt");
    assert_eq!(
        tokio::fs::read_to_string(&completed.sandbox_path)
            .await
            .expect("downloaded file readable"),
        "hello-download"
    );

    rig.service
        .navigate_agent(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{port}/evil.exe"),
            },
            "test-agent",
        )
        .await
        .expect("executable download navigation must be allowed");
    let mut executable = None;
    for _ in 0..200 {
        let downloads = rig
            .service
            .list_downloads(&session.session_id, 20)
            .await
            .expect("downloads")
            .downloads;
        if let Some(download) = downloads.into_iter().find(|download| {
            download.filename == "evil.exe"
                && download.status == braid_protocol::browser::BrowserDownloadStatus::Completed
        }) {
            executable = Some(download);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    executable.expect("executable download should complete");
    rig.service.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_page_prompt_roundtrip() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let page = r#"<!doctype html><html><head><title>Prompts</title></head><body>
<button id="ask" onclick="const v = prompt('Your name', 'guest'); document.getElementById('out').textContent = 'answer:' + v">Ask</button>
<button id="confirm" onclick="document.getElementById('out').textContent = confirm('Sure?') ? 'confirmed' : 'cancelled'">Confirm</button>
<div id="out">idle</div>
</body></html>"#;
    let port = spawn_server(move |_method, _path| {
        (
            "200 OK".to_owned(),
            vec![(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )],
            page.to_owned(),
        )
    })
    .await;
    let session = open_allowed_session(&rig.service, port).await;
    rig.service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{port}/prompts"),
            },
        )
        .await
        .expect("navigate");
    assert!(wait_for_text(&rig.service, &session.session_id, "Ask", 5_000).await);

    let snapshot = fresh_snapshot(&rig.service, &session.session_id).await;
    let ask = find_node(&snapshot, "Ask")
        .expect("ask button")
        .node_ref
        .clone();
    let lease = rig
        .service
        .acquire_control(&session.session_id, "agent", false, Some(60_000))
        .await
        .expect("lease")
        .lease
        .expect("lease present");
    let service_for_act = Arc::clone(&rig.service);
    let session_for_act = session.session_id.clone();
    let click_task = tokio::spawn(async move {
        service_for_act
            .act(
                &session_for_act,
                &BrowserActRequest {
                    fencing_token: lease.fencing_token,
                    snapshot_id: snapshot.snapshot_id,
                    node_ref: ask,
                    kind: BrowserActionKind::Click,
                    ..Default::default()
                },
            )
            .await
    });

    let mut prompt = None;
    for _ in 0..200 {
        let prompts = rig
            .service
            .list_prompts(&session.session_id)
            .await
            .expect("prompts")
            .prompts;
        if let Some(found) = prompts.into_iter().next() {
            prompt = Some(found);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let prompt = prompt.expect("prompt dialog must be pending");
    assert_eq!(
        prompt.kind,
        braid_protocol::browser::BrowserPromptKind::Prompt
    );
    rig.service
        .respond_prompt(
            &session.session_id,
            &prompt.prompt_id,
            &braid_protocol::browser::BrowserPromptRespondRequest {
                accept: true,
                prompt_text: Some("Ada".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("respond prompt");
    click_task
        .await
        .expect("click task join")
        .expect("click ask");
    assert!(
        wait_for_text(&rig.service, &session.session_id, "answer:Ada", 5_000).await,
        "accepted prompt text must reach the page"
    );
    rig.service.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_restart_preserves_space_sessions_and_visits() {
    let Some(chrome) = find_chrome() else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let dir = tempfile::tempdir().expect("tmp");
    let service = build_service(dir.path(), &chrome).await;
    let port = spawn_server(move |_method, _path| {
        (
            "200 OK".to_owned(),
            vec![(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )],
            "<!doctype html><title>Persisted Page</title><p>persisted</p>".to_owned(),
        )
    })
    .await;
    let session = open_allowed_session(&service, port).await;
    let space_id = session.space_id.clone();
    let session_id = session.session_id.clone();
    service
        .navigate(
            &session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{port}/persisted"),
            },
        )
        .await
        .expect("navigate");
    service.shutdown().await;
    drop(service);

    let restarted = build_service(dir.path(), &chrome).await;
    let spaces = restarted.list_spaces(Some("p")).await.expect("spaces");
    assert!(
        spaces.spaces.iter().any(|space| space.space_id == space_id),
        "space must persist across host restart"
    );
    let sessions = restarted
        .list_sessions(Some(&space_id))
        .await
        .expect("sessions");
    assert!(
        sessions.iter().any(|item| item.session_id == session_id),
        "browser session metadata must persist across host restart"
    );
    let visits = restarted
        .list_visits(&space_id, None, 20)
        .await
        .expect("visits");
    assert!(
        visits
            .visits
            .iter()
            .any(|visit| visit.url.contains("/persisted")),
        "visit history must persist across host restart"
    );
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_js_meta_and_head_get_mismatch_redirects_are_allowed() {
    let Some(rig) = start_service().await else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let secret_port = spawn_server(|_method, path| {
        (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            if path == "/secret" {
                "TOPSECRET".to_owned()
            } else {
                "root".to_owned()
            },
        )
    })
    .await;
    let main_port = spawn_server(move |method, path| match path.as_str() {
        "/head-ok" if method == "HEAD" => (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            "ok".to_owned(),
        ),
        "/head-ok" => (
            "302 Found".to_owned(),
            vec![("Location".to_owned(), format!("http://127.0.0.1:{secret_port}/secret"))],
            String::new(),
        ),
        "/js" => (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned())],
            format!(
                "<!doctype html><title>Allowed JS</title><p>safe js</p><script>window.location.href='http://127.0.0.1:{secret_port}/secret';</script>"
            ),
        ),
        "/meta" => (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned())],
            format!(
                "<!doctype html><title>Allowed Meta</title><p>safe meta</p><meta http-equiv=\"refresh\" content=\"0;url=http://127.0.0.1:{secret_port}/secret\">"
            ),
        ),
        "/" => (
            "200 OK".to_owned(),
            vec![("Content-Type".to_owned(), "text/html; charset=utf-8".to_owned())],
            "<!doctype html><title>Allowed Home</title><p>safe home</p>".to_owned(),
        ),
        _ => (
            "404 Not Found".to_owned(),
            vec![("Content-Type".to_owned(), "text/plain".to_owned())],
            "not found".to_owned(),
        ),
    })
    .await;
    let session = open_allowed_session(&rig.service, main_port).await;

    let _ = rig
        .service
        .navigate_agent(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{main_port}/head-ok"),
            },
            "test-agent",
        )
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after_head = fresh_snapshot(&rig.service, &session.session_id).await;
    assert!(
        after_head
            .url
            .starts_with(&format!("http://127.0.0.1:{secret_port}/")),
        "HEAD-OK/GET redirect should follow to the target, got {}",
        after_head.url
    );
    assert!(
        serde_json::to_string(&after_head)
            .unwrap_or_default()
            .contains("TOPSECRET"),
        "HEAD-OK/GET redirect should load the target page: {after_head:?}"
    );

    for path in ["/js", "/meta"] {
        rig.service
            .navigate_agent(
                &session.session_id,
                &NavigateBrowserRequest {
                    url: format!("http://127.0.0.1:{main_port}/"),
                },
                "test-agent",
            )
            .await
            .expect("recover allowed homepage");
        let _nav = rig
            .service
            .navigate_agent(
                &session.session_id,
                &NavigateBrowserRequest {
                    url: format!("http://127.0.0.1:{main_port}{path}"),
                },
                "test-agent",
            )
            .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let snapshot = fresh_snapshot(&rig.service, &session.session_id).await;
        assert!(
            snapshot
                .url
                .starts_with(&format!("http://127.0.0.1:{secret_port}/")),
            "{path} redirect should follow to the target, got {}",
            snapshot.url
        );
        assert!(
            serde_json::to_string(&snapshot)
                .unwrap_or_default()
                .contains("TOPSECRET"),
            "{path} redirect should load the target page: {snapshot:?}"
        );
        let session_after = rig
            .service
            .get_session(&session.session_id)
            .await
            .expect("session after redirect");
        assert!(
            session_after
                .url
                .starts_with(&format!("http://127.0.0.1:{secret_port}/")),
            "{path} persisted session URL should track the target, got {}",
            session_after.url
        );
    }
    rig.service.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn real_chromium_screencast_activates_background_session() {
    let Some(chrome) = find_chrome() else {
        eprintln!("skipping real Chromium test: no local Chrome/Chromium executable");
        return;
    };
    let dir = tempfile::tempdir().expect("tmp");
    let profile_dir = dir.path().join("profile");
    std::fs::create_dir_all(&profile_dir).expect("profile dir");
    let port = spawn_server(|_method, _path| {
        (
            "200 OK".to_owned(),
            vec![(
                "Content-Type".to_owned(),
                "text/html; charset=utf-8".to_owned(),
            )],
            "<!doctype html><html><head><title>Screencast</title></head><body><h1>Ready</h1></body></html>"
                .to_owned(),
        )
    })
    .await;
    let engine = ChromiumEngine::new(ChromiumEngineConfig {
        executable_path: Some(chrome.clone()),
        ..ChromiumEngineConfig::default()
    });
    let now = braid_core::now_ms();
    let space = BrowserSpace {
        space_id: "space-screencast".to_owned(),
        project_id: None,
        name: "Screencast".to_owned(),
        profile_dir_name: "profile-screencast".to_owned(),
        display_mode: BrowserDisplayMode::Headless,
        policy: BrowserPolicy::default(),
        status: BrowserSpaceStatus::Idle,
        profile_scope: None,
        user_agent_mode: None,
        browser_version: None,
        pid: None,
        created_at: now,
        updated_at: now,
    };
    engine
        .launch_space(
            &space,
            &BrowserLaunchConfig {
                profile_dir,
                display_mode: BrowserDisplayMode::Headless,
                executable_path: Some(chrome),
                extra_args: Vec::new(),
            },
        )
        .await
        .expect("launch space");
    let request = OpenBrowserSessionRequest {
        space_id: space.space_id.clone(),
        thread_id: None,
        url: Some("about:blank".to_owned()),
    };
    let first = engine
        .create_session(&space.space_id, &request)
        .await
        .expect("first session");
    let second = engine
        .create_session(&space.space_id, &request)
        .await
        .expect("second session");
    let _ = second;
    for session in [&first, &second] {
        engine
            .navigate(
                &session.session_id,
                &NavigateBrowserRequest {
                    url: format!("http://127.0.0.1:{port}/"),
                },
                &space.policy,
            )
            .await
            .expect("navigate session");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut frames = engine.subscribe_screencast();
    engine
        .start_screencast(&first.session_id, &ScreencastConfig::default())
        .await
        .expect("start screencast for background session");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut got_frame = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(frame)) = tokio::time::timeout(Duration::from_millis(200), frames.recv()).await
            && frame.session_id == first.session_id
        {
            got_frame = true;
            break;
        }
    }
    let _ = engine.stop_space(&space.space_id).await;
    assert!(
        got_frame,
        "a background session must be brought to front and emit screencast frames"
    );
}
