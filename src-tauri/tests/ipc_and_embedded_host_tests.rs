//! End-to-end checks for the desktop shell's embedded host, configuration and native helpers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use braid_core::HostConfig;
use braid_core::ports::SecretStore;
use braid_desktop_lib::{
    ExitAction, LocalHostEndpoint, commands, decide_exit_request, handle_exit_request, logging,
    secret, start_local_host, start_local_host_with_secret_store,
};
use braid_protocol::host::HostKind;
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header;

/// An isolated stand-in for the host's `~/.braid` directory. Every config and log case gets its
/// own temp directory, so the developer's real home directory is never read or written.
fn isolated_braid_home() -> tempfile::TempDir {
    tempfile::tempdir().expect("isolated Braid home")
}

#[tokio::test]
async fn embedded_host_binds_loopback_with_ephemeral_token_and_releases_it() {
    let dir = tempfile::tempdir().expect("temp data dir");
    let handle = start_local_host(dir.path().to_path_buf()).expect("embedded host starts");
    let endpoint = handle.endpoint();

    assert_eq!(endpoint.session_token.len(), 64);
    assert!(
        endpoint
            .session_token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "session token must be lowercase hex"
    );
    assert!(endpoint.host_id.len() >= 32);
    assert!(endpoint.http_url.starts_with("http://127.0.0.1:"));
    assert!(endpoint.ws_url.starts_with("ws://127.0.0.1:"));

    let health = get_health(&endpoint).await;
    assert!(health.contains("200 OK"), "health response: {health}");
    assert!(
        health.contains(&endpoint.host_id),
        "health body must report the host id"
    );

    let rejected = connect_ws(&endpoint, "https://evil.example").await;
    match rejected {
        Err(error) => assert!(
            error.to_string().contains("403"),
            "disallowed origin should be forbidden, got: {error}"
        ),
        Ok(_) => panic!("a foreign origin must not upgrade"),
    }

    let (mut stream, response) = connect_ws(&endpoint, "tauri://localhost")
        .await
        .expect("the tauri origin upgrades");
    assert_eq!(
        response
            .headers()
            .get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok()),
        Some("braid.v1")
    );
    let ready = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("ready frame arrives");
    assert!(ready.is_some(), "the accepted socket sends a ready frame");
    let _ = stream.close(None).await;

    let addr = endpoint.http_url.trim_start_matches("http://").to_owned();
    handle.shutdown().await;
    assert!(
        tokio::net::TcpStream::connect(&addr).await.is_err(),
        "shutdown must release the listener"
    );

    let restarted = start_local_host(dir.path().to_path_buf()).expect("host restarts");
    assert_eq!(
        restarted.endpoint().host_id,
        endpoint.host_id,
        "host id is stable across restarts"
    );
    restarted.shutdown().await;
}

#[tokio::test]
async fn keyring_mock_store_round_trips_without_a_keychain_prompt() {
    let store = secret::mock_store().expect("mock store");
    let key = "remote-host-token";
    assert_eq!(store.get(key).await.expect("read missing"), None);
    store.set(key, "secret-value").await.expect("write");
    assert_eq!(
        store.get(key).await.expect("read present").as_deref(),
        Some("secret-value")
    );
    store.delete(key).await.expect("delete");
    assert_eq!(store.get(key).await.expect("read after delete"), None);
    store.set(key, "again").await.expect("rewrite");
    store.delete(key).await.expect("idempotent delete");
}

#[test]
fn command_helpers_are_invocable_without_a_webview() {
    assert_eq!(
        commands::directory_selection(Some(PathBuf::from("/tmp/braid-project"))),
        Some("/tmp/braid-project".to_owned())
    );
    assert_eq!(commands::directory_selection(None), None);

    assert_eq!(
        commands::resolve_window_action("minimize"),
        Ok(commands::WindowAction::Minimize)
    );
    assert_eq!(
        commands::resolve_window_action("maximize"),
        Ok(commands::WindowAction::Maximize)
    );
    assert_eq!(
        commands::resolve_window_action("close"),
        Ok(commands::WindowAction::Close)
    );
    assert!(commands::resolve_window_action("explode").is_err());

    assert_eq!(commands::tray_badge_text(None), None);
    assert_eq!(commands::tray_badge_text(Some(0)), None);
    assert_eq!(commands::tray_badge_text(Some(3)).as_deref(), Some("3"));

    assert!(commands::open_in_editor("   ", None).is_err());
}

// --- AC-012 boundary 1: absent config uses defaults and keeps HostKind::LocalEmbedded. ---

#[tokio::test]
async fn absent_config_starts_with_defaults_and_embedded_host_kind() {
    let home = isolated_braid_home();
    assert!(!HostConfig::path_in(home.path()).exists());

    let handle = start_local_host(home.path().to_path_buf()).expect("defaults on absent config");
    let descriptor = handle.descriptor();
    assert_eq!(descriptor.kind, HostKind::LocalEmbedded);

    let limits = handle.runtime_limits();
    assert_eq!(limits.outbox_poll_interval_ms, 1_000);
    assert_eq!(limits.maintenance_interval_secs, 300);
    assert_eq!(limits.watchdog_streaming_timeout_secs, 120);
    assert_eq!(limits.watchdog_reasoning_timeout_secs, 300);
    assert_eq!(limits.watchdog_tool_timeout_secs, 600);
    assert_eq!(limits.idle_process_reap_secs, 300);

    let origins = handle.allowed_origins();
    assert!(origins.iter().any(|origin| origin == "tauri://localhost"));
    handle.shutdown().await;
}

// --- AC-012 boundary 2: valid config reaches descriptor, allowlist and all six intervals. ---

#[tokio::test]
async fn valid_config_drives_descriptor_origins_and_all_six_intervals() {
    let home = isolated_braid_home();
    std::fs::write(
        HostConfig::path_in(home.path()),
        r#"
display_name = "Braid Desktop Test Host"
allowed_origins = ["https://app.example", "https://admin.example"]
outbox_poll_interval_ms = 250
maintenance_interval_secs = 30
watchdog_streaming_timeout_secs = 15
watchdog_reasoning_timeout_secs = 45
watchdog_tool_timeout_secs = 90
idle_process_reap_secs = 60
"#,
    )
    .expect("write config");

    let handle = start_local_host(home.path().to_path_buf()).expect("valid config starts");
    let descriptor = handle.descriptor();
    assert_eq!(descriptor.kind, HostKind::LocalEmbedded);
    assert_eq!(descriptor.display_name, "Braid Desktop Test Host");

    let origins = handle.allowed_origins();
    assert!(origins.iter().any(|origin| origin == "https://app.example"));
    assert!(
        origins
            .iter()
            .any(|origin| origin == "https://admin.example")
    );

    let limits = handle.runtime_limits();
    assert_eq!(limits.outbox_poll_interval_ms, 250);
    assert_eq!(limits.maintenance_interval_secs, 30);
    assert_eq!(limits.watchdog_streaming_timeout_secs, 15);
    assert_eq!(limits.watchdog_reasoning_timeout_secs, 45);
    assert_eq!(limits.watchdog_tool_timeout_secs, 90);
    assert_eq!(limits.idle_process_reap_secs, 60);
    handle.shutdown().await;
}

// --- AC-012 boundary 3: malformed TOML, wrong type and zero interval fail closed. ---

#[tokio::test]
async fn invalid_configs_fail_closed_and_leave_no_bound_listener() {
    for (label, contents) in [
        ("malformed", "display_name = [broken\n"),
        ("wrong type", "outbox_poll_interval_ms = \"fast\"\n"),
        ("zero interval", "outbox_poll_interval_ms = 0\n"),
    ] {
        let home = isolated_braid_home();
        let path = HostConfig::path_in(home.path());
        std::fs::write(&path, contents).expect("write invalid config");
        let error = match start_local_host(home.path().to_path_buf()) {
            Ok(handle) => {
                handle.shutdown().await;
                panic!("{label} config must fail closed before binding");
            }
            Err(error) => error,
        };
        assert!(
            error.to_lowercase().contains("config"),
            "{label} error must name the config cause: {error}"
        );

        // A valid config in the same directory starts cleanly, proving the failed attempt
        // neither bound a listener nor left a stale host behind.
        std::fs::write(&path, "").expect("replace invalid config");
        let recovered = start_local_host(home.path().to_path_buf())
            .unwrap_or_else(|retry| panic!("{label} failure must not poison startup: {retry}"));
        recovered.shutdown().await;
    }
}

// --- AC-012 boundary 4: a test-provided SecretStore is injected into server state. ---

#[tokio::test]
async fn injected_secret_store_round_trips_without_a_keychain_prompt() {
    let home = isolated_braid_home();
    let store: Arc<dyn SecretStore> = Arc::new(secret::mock_store().expect("mock store"));
    let handle = start_local_host_with_secret_store(home.path().to_path_buf(), Arc::clone(&store))
        .expect("host with injected store");

    let injected = handle.secret_store();
    assert!(
        Arc::ptr_eq(&store, &injected),
        "the exact test store must be injected into server state"
    );
    injected
        .set("desktop-probe", "round-trip")
        .await
        .expect("set through injected store");
    assert_eq!(
        injected
            .get("desktop-probe")
            .await
            .expect("get through injected store")
            .as_deref(),
        Some("round-trip")
    );
    handle.shutdown().await;
}

// --- AC-012 boundary 5: debug origins and build.devUrl. ---

#[test]
fn debug_build_allows_vite_origins_and_config_declares_dev_url() {
    let origins = braid_desktop_lib::allowed_origins();
    assert!(origins.iter().any(|origin| origin == "tauri://localhost"));
    assert!(
        origins
            .iter()
            .any(|origin| origin == "http://tauri.localhost")
    );
    #[cfg(debug_assertions)]
    {
        assert!(
            origins
                .iter()
                .any(|origin| origin == "http://localhost:5173")
        );
        assert!(
            origins
                .iter()
                .any(|origin| origin == "http://127.0.0.1:5173")
        );
    }

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let raw = std::fs::read_to_string(manifest.join("tauri.conf.json")).expect("tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&raw).expect("valid tauri config JSON");
    let dev_url = conf["build"]["devUrl"].as_str();
    assert!(
        matches!(
            dev_url,
            Some("http://localhost:5173" | "http://127.0.0.1:5173")
        ),
        "build.devUrl must point at the Vite dev server, got {dev_url:?}"
    );
}

// --- AC-012 boundary 6: active-turn exit guard and observable runtime shutdown. ---

#[tokio::test]
async fn exit_guard_blocks_unconfirmed_active_exit_and_shuts_down_when_allowed() {
    assert_eq!(decide_exit_request(true, false), ExitAction::Block);
    assert_eq!(decide_exit_request(true, true), ExitAction::Allow);
    assert_eq!(decide_exit_request(false, false), ExitAction::Allow);

    let home = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("host for exit guard");
    let addr = handle
        .endpoint()
        .http_url
        .trim_start_matches("http://")
        .to_owned();

    assert_eq!(
        handle_exit_request(&handle, true, false).await,
        ExitAction::Block
    );
    assert!(
        !handle.runtime_is_shutdown(),
        "a blocked exit must not shut the runtime down"
    );
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_ok(),
        "a blocked exit must leave the host serving"
    );

    assert_eq!(
        handle_exit_request(&handle, false, false).await,
        ExitAction::Allow
    );
    assert!(
        handle.runtime_is_shutdown(),
        "an idle exit must invoke RuntimeHandle::shutdown()"
    );
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_err(),
        "an allowed exit must release the listener"
    );

    let confirmed_home = isolated_braid_home();
    let confirmed =
        start_local_host(confirmed_home.path().to_path_buf()).expect("host for confirmed exit");
    assert_eq!(
        handle_exit_request(&confirmed, true, true).await,
        ExitAction::Allow
    );
    assert!(
        confirmed.runtime_is_shutdown(),
        "a user-confirmed exit during a turn must shut the runtime down"
    );
}

// --- AC-012 boundary 7: tray badge/tooltip mapping for zero, small and large counts. ---

#[test]
fn tray_badge_maps_counts_to_badge_and_tooltip_without_panics() {
    let (badge, tooltip) = commands::tray_badge(None);
    assert_eq!(badge, None);
    assert!(!tooltip.is_empty(), "an absent count still needs a tooltip");

    let (badge, tooltip) = commands::tray_badge(Some(0));
    assert_eq!(badge, None);
    assert!(!tooltip.is_empty(), "a zero count still needs a tooltip");

    let (badge, tooltip) = commands::tray_badge(Some(3));
    assert_eq!(badge.as_deref(), Some("3"));
    assert!(tooltip.contains('3'));

    let (badge, tooltip) = commands::tray_badge(Some(u32::MAX));
    assert_eq!(badge.as_deref(), Some("4294967295"));
    assert!(tooltip.contains("4294967295"));
}

// --- AC-012 boundary 8: rotating log file and five-class redaction with UUID preservation. ---

#[test]
fn rotating_logs_are_created_and_redact_credentials_but_keep_uuids() {
    let home = isolated_braid_home();
    let log_file = logging::init_for_data_dir(home.path()).expect("rotate log init");
    assert!(log_file.starts_with(home.path().join("logs")));
    assert_eq!(
        log_file.extension().and_then(|ext| ext.to_str()),
        Some("log")
    );
    assert!(
        log_file.exists(),
        "the rolling appender must create a log file"
    );

    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let base64url = "QWxhZGRpbjpPcGVuU2VzYW1lS2V5MjAyNg";
    let authorization = "Bearer SENSITIVE_AUTHORIZATION_VALUE";
    let cookie = "braid_session=SENSITIVE_COOKIE_VALUE";
    let subprotocol = "auth.SENSITIVE_SUBPROTOCOL_TOKEN";
    let probe = format!(
        "correlation_id={uuid} token={hex} b64={base64url} Authorization: {authorization} \
         Cookie: {cookie} Sec-WebSocket-Protocol: braid.v1, {subprotocol}"
    );

    let redacted = logging::redact(&probe);
    assert!(
        redacted.contains(uuid),
        "UUID must stay readable: {redacted}"
    );
    assert!(
        !redacted.contains(hex),
        "64-hex token must be masked: {redacted}"
    );
    assert!(
        !redacted.contains(base64url),
        "long Base64URL token must be masked: {redacted}"
    );
    assert!(
        !redacted.contains("SENSITIVE_AUTHORIZATION_VALUE"),
        "Authorization value must be masked: {redacted}"
    );
    assert!(
        !redacted.contains("SENSITIVE_COOKIE_VALUE"),
        "Cookie value must be masked: {redacted}"
    );
    assert!(
        !redacted.contains("SENSITIVE_SUBPROTOCOL_TOKEN"),
        "auth. subprotocol must be masked: {redacted}"
    );
    assert!(redacted.contains("braid.v1"), "protocol name must survive");
}

async fn get_health(endpoint: &LocalHostEndpoint) -> String {
    let addr = endpoint.http_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to the health endpoint");
    let request = format!(
        "GET /api/health HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
        endpoint.session_token
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write health request");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("read health response");
    response
}

async fn connect_ws(
    endpoint: &LocalHostEndpoint,
    origin: &str,
) -> Result<
    (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        tokio_tungstenite::tungstenite::handshake::client::Response,
    ),
    tokio_tungstenite::tungstenite::Error,
> {
    let mut request = endpoint.ws_url.as_str().into_client_request()?;
    request
        .headers_mut()
        .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    request.headers_mut().insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_str(&format!("braid.v1, auth.{}", endpoint.session_token)).unwrap(),
    );
    connect_async(request).await
}

async fn desktop_http(
    endpoint: &LocalHostEndpoint,
    method: &str,
    path: &str,
    body: Option<String>,
) -> (String, String) {
    let addr = endpoint.http_url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to embedded host");
    let payload = body.unwrap_or_default();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        endpoint.session_token,
        payload.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write embedded host request");
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("embedded host responds promptly")
        .expect("read response");
    let response = String::from_utf8_lossy(&response).into_owned();
    let status = response
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

/// AC-012/AC-013: the embedded host advertises the same channels and its exit guard observes
/// running PTYs through the real HTTP surface, tearing everything down on a confirmed exit.
#[tokio::test]
async fn desktop_l4_wiring_and_pty_aware_exit_guard() {
    let home = isolated_braid_home();
    let handle = start_local_host(home.path().to_path_buf()).expect("embedded host starts");
    let capabilities = handle.descriptor().capabilities;
    assert!(capabilities.supports_pty, "desktop host must enable PTY");
    assert!(
        capabilities.supports_paginated_diff,
        "desktop host must enable paginated diff"
    );
    assert!(
        capabilities.supports_attachments,
        "desktop host must enable attachments"
    );
    assert_eq!(capabilities.max_attachment_bytes, 10 * 1024 * 1024);

    let endpoint = handle.endpoint();
    let (status, body) = desktop_http(
        &endpoint,
        "POST",
        "/api/projects",
        Some(
            serde_json::json!({
                "name": "desktop-wiring",
                "root_path": home.path().to_string_lossy(),
                "default_branch": "main",
            })
            .to_string(),
        ),
    )
    .await;
    assert!(status.contains("200 OK"), "create project: {status} {body}");
    let project: serde_json::Value = serde_json::from_str(body.trim()).expect("project json");
    let project_id = project["project_id"].as_str().expect("project id");
    let (status, body) = desktop_http(
        &endpoint,
        "GET",
        &format!("/api/projects/{project_id}/workspaces"),
        None,
    )
    .await;
    assert!(status.contains("200 OK"), "workspace listing: {status} {body}");
    let workspaces: serde_json::Value = serde_json::from_str(body.trim()).expect("workspaces json");
    let workspace_id = workspaces["workspaces"][0]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_owned();

    let (status, body) = desktop_http(
        &endpoint,
        "POST",
        &format!("/api/workspaces/{workspace_id}/pty"),
        Some(serde_json::json!({ "workspace_id": workspace_id }).to_string()),
    )
    .await;
    assert!(status.contains("200 OK"), "create PTY: {status} {body}");
    let session: serde_json::Value = serde_json::from_str(body.trim()).expect("pty json");
    let session_id = session["session_id"].as_str().expect("session id");

    assert_eq!(
        handle_exit_request(&handle, false, false).await,
        ExitAction::Block,
        "a running PTY must block an unconfirmed exit"
    );
    assert!(!handle.runtime_is_shutdown());

    let (status, body) = desktop_http(
        &endpoint,
        "DELETE",
        &format!("/api/pty/{session_id}"),
        None,
    )
    .await;
    assert!(status.contains("200 OK"), "close PTY: {status} {body}");
    assert_eq!(
        handle_exit_request(&handle, false, true).await,
        ExitAction::Allow,
        "a confirmed exit must tear down the host"
    );
    assert!(handle.runtime_is_shutdown());
    let addr = endpoint.http_url.trim_start_matches("http://").to_owned();
    assert!(
        tokio::net::TcpStream::connect(addr.as_str()).await.is_err(),
        "confirmed shutdown must release the listener and all watchers"
    );
}
