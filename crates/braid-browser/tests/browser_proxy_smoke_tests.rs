use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use braid_browser::{
    BrowserDiscovery, BrowserDiscoveryConfig, BrowserProxyConfig, BrowserSandboxConfig,
    BrowserService, BrowserServiceConfig, BrowserSpaceConfig, ChromiumEngine, ChromiumEngineConfig,
};
use braid_core::proxy::{ProxyMode, ProxyRuntime, ProxySettings, SystemProxy};
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::browser::{
    BrowserDisplayMode, BrowserPolicy, CreateBrowserSpaceRequest, NavigateBrowserRequest,
    OpenBrowserSessionRequest, PolicyDecision,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn mock_proxy(log: Arc<Mutex<Vec<String>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
                        log.lock().unwrap().push(head);
                        break;
                    }
                    match client.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let html = "<!doctype html><html><head><title>Proxied Page</title></head><body>via proxy</body></html>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = client.write_all(response.as_bytes()).await;
                let _ = client.shutdown().await;
            });
        }
    });
    port
}

async fn local_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind local");
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = client.read(&mut buf).await;
                let html = "<!doctype html><html><head><title>Local Page</title></head><body>local direct</body></html>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = client.write_all(response.as_bytes()).await;
                let _ = client.shutdown().await;
            });
        }
    });
    port
}

#[tokio::test]
async fn real_chromium_navigation_proxies_external_and_keeps_loopback_direct() {
    let chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
    if !std::path::Path::new(chrome).is_file() {
        return;
    }
    let dir = tempfile::tempdir().expect("tmp");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().join("data"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(3600),
    })
    .await
    .expect("storage");
    let proxy_log = Arc::new(Mutex::new(Vec::new()));
    let proxy_port = mock_proxy(Arc::clone(&proxy_log)).await;
    let runtime = ProxyRuntime::start_with_sources(
        dir.path(),
        Arc::new(|| SystemProxy::None),
        Arc::new(|_| None),
    )
    .await
    .expect("proxy runtime");
    runtime
        .update_settings(ProxySettings {
            mode: ProxyMode::Manual,
            manual_url: Some(format!("http://127.0.0.1:{proxy_port}")),
        })
        .await
        .expect("save proxy");
    let engine = ChromiumEngine::new(ChromiumEngineConfig {
        executable_path: Some(PathBuf::from(chrome)),
        proxy: Some(BrowserProxyConfig {
            relay_url: runtime.relay_url().to_owned(),
        }),
        ..ChromiumEngineConfig::default()
    });
    let discovery = BrowserDiscovery::with_proxy(
        BrowserDiscoveryConfig {
            custom_path: Some(PathBuf::from(chrome)),
            cft_root: dir.path().join("cft"),
        },
        &runtime,
    );
    let service = BrowserService::new(
        storage.clone(),
        Arc::new(engine),
        discovery,
        BrowserServiceConfig {
            spaces: BrowserSpaceConfig {
                profiles_root: dir.path().join("profiles"),
                ..Default::default()
            },
            sandbox: BrowserSandboxConfig {
                root: dir.path().join("sandbox"),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .with_proxy(Arc::clone(&runtime));
    let local_port = local_server().await;
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("p".to_owned()),
            name: "smoke".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: Some(BrowserPolicy {
                default_read: PolicyDecision::Allow,
                default_execute: PolicyDecision::Allow,
                default_upload: PolicyDecision::Allow,
                allowed_localhost_ports: vec![local_port],
                ..Default::default()
            }),
        })
        .await
        .expect("space");
    let session = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space.space_id,
            thread_id: None,
            url: Some("about:blank".to_owned()),
        })
        .await
        .expect("session");

    let proxied = service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: "http://example.test/hello".to_owned(),
            },
        )
        .await;
    let response = proxied.expect("external navigation must succeed");
    assert!(
        response.session.title.contains("Proxied"),
        "title={:?}",
        response.session
    );
    assert!(
        proxy_log
            .lock()
            .unwrap()
            .iter()
            .any(|head| head.contains("example.test")),
        "proxy log={:?}",
        proxy_log.lock().unwrap()
    );

    let proxied_before = proxy_log.lock().unwrap().len();
    let local = service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: format!("http://127.0.0.1:{local_port}/"),
            },
        )
        .await;
    assert!(local.is_ok(), "local navigate failed: {local:?}");
    let response = local.unwrap();
    assert!(
        response.session.title.contains("Local"),
        "title={:?}",
        response.session
    );
    {
        let entries = proxy_log.lock().unwrap();
        let leaked_loopback: Vec<_> = entries[proxied_before..]
            .iter()
            .filter(|head| {
                let lower = head.to_ascii_lowercase();
                lower.contains("127.0.0.1") || lower.contains("localhost")
            })
            .collect();
        assert!(
            leaked_loopback.is_empty(),
            "loopback page must not hit the proxy: {leaked_loopback:?}"
        );
    }
    service.shutdown().await;
}
