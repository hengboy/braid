//! End-to-end checks for the desktop shell's embedded host and native command helpers.

use std::path::PathBuf;
use std::time::Duration;

use braid_core::ports::SecretStore;
use braid_desktop_lib::{LocalHostEndpoint, commands, secret, start_local_host};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::http::header;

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

    let addr = endpoint
        .http_url
        .trim_start_matches("http://")
        .to_owned();
    handle.shutdown().await;
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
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
