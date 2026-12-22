use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use braid_core::proxy::{
    ProxyEndpoint, ProxyMode, ProxyRuntime, ProxySettings, ProxySource, SystemProxy,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

async fn read_head(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let leftover = buffer[position + 4..].to_vec();
            buffer.truncate(position);
            return (String::from_utf8_lossy(&buffer).into_owned(), leftover);
        }
        let read = stream.read(&mut chunk).await.expect("read head");
        if read == 0 {
            panic!("connection closed before head completed");
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

async fn relay_addr(runtime: &ProxyRuntime) -> SocketAddr {
    runtime
        .relay_url()
        .strip_prefix("http://")
        .expect("http relay URL")
        .parse()
        .expect("relay socket address")
}

async fn start_runtime(dir: &std::path::Path) -> Arc<ProxyRuntime> {
    ProxyRuntime::start_with_sources(dir, Arc::new(|| SystemProxy::None), Arc::new(|_| None))
        .await
        .expect("start proxy runtime")
}

async fn set_manual(runtime: &ProxyRuntime, url: &str) {
    runtime
        .update_settings(ProxySettings {
            mode: ProxyMode::Manual,
            manual_url: Some(url.to_owned()),
        })
        .await
        .expect("save manual proxy");
}

async fn start_echo_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind echo");
    let address = listener.local_addr().expect("echo addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                loop {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            if stream.write_all(&buffer[..read]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });
    address
}

type HeadLog = Arc<Mutex<Vec<String>>>;

async fn start_connect_proxy(origin: SocketAddr) -> (SocketAddr, HeadLog) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let address = listener.local_addr().expect("proxy addr");
    let log: HeadLog = Arc::new(Mutex::new(Vec::new()));
    let thread_log = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let log = Arc::clone(&thread_log);
            tokio::spawn(async move {
                let (head, leftover) = read_head(&mut client).await;
                log.lock().unwrap().push(head.clone());
                let mut upstream = TcpStream::connect(origin).await.expect("connect echo");
                client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .expect("write 200");
                if !leftover.is_empty() {
                    upstream.write_all(&leftover).await.expect("write leftover");
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (address, log)
}

async fn start_http_proxy() -> (SocketAddr, HeadLog) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let address = listener.local_addr().expect("proxy addr");
    let log: HeadLog = Arc::new(Mutex::new(Vec::new()));
    let thread_log = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let log = Arc::clone(&thread_log);
            tokio::spawn(async move {
                let (head, _) = read_head(&mut client).await;
                log.lock().unwrap().push(head);
                let _ = client
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nvia-proxy",
                    )
                    .await;
                let _ = client.shutdown().await;
            });
        }
    });
    (address, log)
}

#[tokio::test]
async fn http_upstream_connect_tunnel_uses_basic_auth_and_preserves_leftover() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;
    let echo = start_echo_server().await;
    let (proxy_address, log) = start_connect_proxy(echo).await;
    set_manual(
        &runtime,
        &format!("http://user:p%40ss@127.0.0.1:{}", proxy_address.port()),
    )
    .await;

    let mut client = TcpStream::connect(relay_addr(&runtime).await)
        .await
        .expect("connect relay");
    client
        .write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\nhello")
        .await
        .expect("write CONNECT");
    let (head, leftover) = read_head(&mut client).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let mut echo_reply = leftover;
    while echo_reply.len() < 5 {
        let mut chunk = [0u8; 16];
        let read = client.read(&mut chunk).await.expect("read echo");
        assert!(read > 0);
        echo_reply.extend_from_slice(&chunk[..read]);
    }
    assert_eq!(&echo_reply[..5], b"hello");

    let logged = log.lock().unwrap().clone();
    assert_eq!(logged.len(), 1);
    assert!(logged[0].contains("CONNECT example.test:443 HTTP/1.1"));
    assert!(logged[0].contains("Proxy-Authorization: Basic dXNlcjpwQHNz"));
}

#[tokio::test]
async fn http_upstream_forwards_plain_absolute_form_requests() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;
    let (proxy_address, log) = start_http_proxy().await;
    set_manual(
        &runtime,
        &format!("http://127.0.0.1:{}", proxy_address.port()),
    )
    .await;

    let mut client = TcpStream::connect(relay_addr(&runtime).await)
        .await
        .expect("connect relay");
    client
        .write_all(b"GET http://example.test/path?q=1 HTTP/1.1\r\nHost: example.test\r\n\r\n")
        .await
        .expect("write request");
    let mut response = Vec::new();
    client
        .read_to_end(&mut response)
        .await
        .expect("read response");
    let response = String::from_utf8_lossy(&response);
    assert!(response.contains("200 OK"), "{response}");
    assert!(response.ends_with("via-proxy"), "{response}");

    let logged = log.lock().unwrap().clone();
    assert_eq!(logged.len(), 1);
    assert!(
        logged[0].starts_with("GET http://example.test/path?q=1 HTTP/1.1"),
        "{}",
        logged[0]
    );
    assert!(logged[0].contains("Connection: close"));
}

#[tokio::test]
async fn socks5_upstream_authenticates_and_rewrites_plain_requests() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;

    let origin_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind origin");
    let origin_address = origin_listener.local_addr().expect("origin addr");
    let origin_requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let origin_log = Arc::clone(&origin_requests);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = origin_listener.accept().await {
            let log = Arc::clone(&origin_log);
            tokio::spawn(async move {
                let (head, _) = read_head(&mut stream).await;
                log.lock().unwrap().push(head);
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\norigin",
                    )
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let socks_requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let socks_log = Arc::clone(&socks_requests);
    let socks_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind socks");
    let socks_address = socks_listener.local_addr().expect("socks addr");
    tokio::spawn(async move {
        while let Ok((mut client, _)) = socks_listener.accept().await {
            let log = Arc::clone(&socks_log);
            tokio::spawn(async move {
                let mut greeting = [0u8; 2];
                client.read_exact(&mut greeting).await.expect("greeting");
                assert_eq!(greeting[0], 5);
                let mut methods = vec![0u8; usize::from(greeting[1])];
                client.read_exact(&mut methods).await.expect("methods");
                assert!(methods.contains(&0x02));
                client.write_all(&[0x05, 0x02]).await.expect("select auth");
                let mut auth_head = [0u8; 2];
                client.read_exact(&mut auth_head).await.expect("auth head");
                assert_eq!(auth_head[0], 1);
                let mut user = vec![0u8; usize::from(auth_head[1])];
                client.read_exact(&mut user).await.expect("user");
                let mut plen = [0u8; 1];
                client.read_exact(&mut plen).await.expect("pass len");
                let mut pass = vec![0u8; usize::from(plen[0])];
                client.read_exact(&mut pass).await.expect("pass");
                assert_eq!(user, b"u");
                assert_eq!(pass, b"p@ss");
                client.write_all(&[0x01, 0x00]).await.expect("auth ok");

                let mut header = [0u8; 4];
                client
                    .read_exact(&mut header)
                    .await
                    .expect("connect header");
                assert_eq!(header, [0x05, 0x01, 0x00, 0x03]);
                let mut length = [0u8; 1];
                client.read_exact(&mut length).await.expect("domain len");
                let mut domain = vec![0u8; usize::from(length[0])];
                client.read_exact(&mut domain).await.expect("domain");
                let mut port = [0u8; 2];
                client.read_exact(&mut port).await.expect("port");
                log.lock().unwrap().push(format!(
                    "{}:{}",
                    String::from_utf8_lossy(&domain),
                    u16::from_be_bytes(port)
                ));
                let mut upstream = TcpStream::connect(origin_address)
                    .await
                    .expect("connect origin");
                client
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                    .await
                    .expect("connect ok");
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });

    set_manual(
        &runtime,
        &format!("socks5://u:p%40ss@127.0.0.1:{}", socks_address.port()),
    )
    .await;
    let mut client = TcpStream::connect(relay_addr(&runtime).await)
        .await
        .expect("connect relay");
    client
        .write_all(
            b"GET http://example.test:8080/hello?x=1 HTTP/1.1\r\nHost: example.test:8080\r\n\r\n",
        )
        .await
        .expect("write request");
    let mut response = Vec::new();
    client
        .read_to_end(&mut response)
        .await
        .expect("read response");
    let response = String::from_utf8_lossy(&response);
    assert!(response.contains("origin"), "{response}");

    assert_eq!(
        socks_requests.lock().unwrap().as_slice(),
        ["example.test:8080"]
    );
    let origin = origin_requests.lock().unwrap().clone();
    assert!(
        origin[0].starts_with("GET /hello?x=1 HTTP/1.1"),
        "{}",
        origin[0]
    );
}

#[tokio::test]
async fn socks5_authentication_failure_never_falls_back_to_direct() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind socks");
    let address = listener.local_addr().expect("socks addr");
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut greeting = [0u8; 2];
                if client.read_exact(&mut greeting).await.is_err() {
                    return;
                }
                let mut methods = vec![0u8; usize::from(greeting[1])];
                if client.read_exact(&mut methods).await.is_err() {
                    return;
                }
                let _ = client.write_all(&[0x05, 0x02]).await;
                let mut auth_head = [0u8; 2];
                if client.read_exact(&mut auth_head).await.is_err() {
                    return;
                }
                let mut discard = vec![0u8; usize::from(auth_head[1])];
                if client.read_exact(&mut discard).await.is_err() {
                    return;
                }
                let mut plen = [0u8; 1];
                if client.read_exact(&mut plen).await.is_err() {
                    return;
                }
                let mut pass = vec![0u8; usize::from(plen[0])];
                if client.read_exact(&mut pass).await.is_err() {
                    return;
                }
                let _ = client.write_all(&[0x01, 0x01]).await;
            });
        }
    });
    set_manual(
        &runtime,
        &format!("socks5://wrong:bad@127.0.0.1:{}", address.port()),
    )
    .await;
    let mut client = TcpStream::connect(relay_addr(&runtime).await)
        .await
        .expect("connect relay");
    client
        .write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n")
        .await
        .expect("write CONNECT");
    let (head, _) = read_head(&mut client).await;
    assert!(head.starts_with("HTTP/1.1 502"), "{head}");
}

#[tokio::test]
async fn unreachable_configured_proxy_returns_bad_gateway() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;
    let closed = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let closed_port = closed.local_addr().expect("addr").port();
    drop(closed);
    set_manual(&runtime, &format!("http://127.0.0.1:{closed_port}")).await;
    let mut client = TcpStream::connect(relay_addr(&runtime).await)
        .await
        .expect("connect relay");
    client
        .write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n")
        .await
        .expect("write CONNECT");
    let (head, _) = read_head(&mut client).await;
    assert!(head.starts_with("HTTP/1.1 502"), "{head}");
}

#[tokio::test]
async fn reqwest_uses_proxy_for_external_and_bypasses_loopback() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;
    let (proxy_address, log) = start_http_proxy().await;
    set_manual(
        &runtime,
        &format!("http://127.0.0.1:{}", proxy_address.port()),
    )
    .await;

    let local_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind local");
    let local_address = local_listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = local_listener.accept().await {
            tokio::spawn(async move {
                let _ = read_head(&mut stream).await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\ndirectok",
                    )
                    .await;
            });
        }
    });

    let client = runtime
        .configure_reqwest(reqwest::Client::builder())
        .build()
        .expect("build reqwest client");
    let local = client
        .get(format!("http://127.0.0.1:{}/health", local_address.port()))
        .send()
        .await
        .expect("local request")
        .text()
        .await
        .expect("local body");
    assert_eq!(local, "directok");
    assert!(log.lock().unwrap().is_empty());

    let remote = client
        .get("http://example.invalid/via")
        .send()
        .await
        .expect("proxied request")
        .text()
        .await
        .expect("proxied body");
    assert_eq!(remote, "via-proxy");
    let logged = log.lock().unwrap().clone();
    assert_eq!(logged.len(), 1);
    assert!(
        logged[0].starts_with("GET http://example.invalid/via HTTP/1.1"),
        "{}",
        logged[0]
    );
}

async fn start_tunnel_echo_proxy(count: Arc<AtomicUsize>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind tunnel proxy");
    let address = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let (head, leftover) = read_head(&mut client).await;
                if !head.starts_with("CONNECT ") {
                    return;
                }
                let _ = client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await;
                if !leftover.is_empty() && client.write_all(&leftover).await.is_err() {
                    return;
                }
                let mut buffer = [0u8; 1024];
                loop {
                    match client.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            if client.write_all(&buffer[..read]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });
    address
}

async fn open_echo_tunnel(runtime: &ProxyRuntime, payload: &[u8]) -> (TcpStream, Vec<u8>) {
    let mut client = TcpStream::connect(relay_addr(runtime).await)
        .await
        .expect("connect relay");
    client
        .write_all(b"CONNECT example.test:443 HTTP/1.1\r\nHost: example.test:443\r\n\r\n")
        .await
        .expect("write CONNECT");
    let (head, leftover) = read_head(&mut client).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    client.write_all(payload).await.expect("write payload");
    let mut received = leftover;
    while received.len() < payload.len() {
        let mut chunk = [0u8; 64];
        let read = client.read(&mut chunk).await.expect("read echo");
        assert!(read > 0, "tunnel closed early");
        received.extend_from_slice(&chunk[..read]);
    }
    (client, received)
}

#[tokio::test]
async fn switching_upstream_closes_existing_tunnels_and_new_connections_use_new_proxy() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;
    let first_count = Arc::new(AtomicUsize::new(0));
    let second_count = Arc::new(AtomicUsize::new(0));
    let first = start_tunnel_echo_proxy(Arc::clone(&first_count)).await;
    let second = start_tunnel_echo_proxy(Arc::clone(&second_count)).await;
    set_manual(&runtime, &format!("http://127.0.0.1:{}", first.port())).await;

    let (mut first_tunnel, reply) = open_echo_tunnel(&runtime, b"one").await;
    assert_eq!(reply, b"one");
    assert_eq!(first_count.load(Ordering::SeqCst), 1);

    set_manual(&runtime, &format!("http://127.0.0.1:{}", second.port())).await;

    let mut probe = [0u8; 1];
    let closed = tokio::time::timeout(Duration::from_secs(2), first_tunnel.read(&mut probe)).await;
    match closed {
        Ok(Ok(0)) | Ok(Err(_)) => {}
        other => panic!("old tunnel stayed open after proxy switch: {other:?}"),
    }

    let (_second_tunnel, reply) = open_echo_tunnel(&runtime, b"two").await;
    assert_eq!(reply, b"two");
    assert_eq!(first_count.load(Ordering::SeqCst), 1);
    assert_eq!(second_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn loopback_target_stays_direct_even_with_proxy_configured() {
    let directory = tempfile::tempdir().expect("tempdir");
    let runtime = start_runtime(directory.path()).await;
    let echo = start_echo_server().await;
    let (proxy_address, log) = start_connect_proxy(echo).await;
    set_manual(
        &runtime,
        &format!("http://127.0.0.1:{}", proxy_address.port()),
    )
    .await;

    let mut client = TcpStream::connect(relay_addr(&runtime).await)
        .await
        .expect("connect relay");
    client
        .write_all(
            format!(
                "CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\nlocal",
                echo.port()
            )
            .as_bytes(),
        )
        .await
        .expect("write local CONNECT");
    let (head, mut received) = read_head(&mut client).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    while received.len() < 5 {
        let mut chunk = [0u8; 16];
        let read = client.read(&mut chunk).await.expect("read local echo");
        assert!(read > 0);
        received.extend_from_slice(&chunk[..read]);
    }
    assert_eq!(&received[..5], b"local");
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn settings_persist_validate_and_auto_source_reports_status() {
    let directory = tempfile::tempdir().expect("tempdir");
    let probe: braid_core::proxy::SystemProbe =
        Arc::new(|| SystemProxy::Proxy("http://127.0.0.1:6152".to_owned()));
    let runtime = ProxyRuntime::start_with_sources(directory.path(), probe, Arc::new(|_| None))
        .await
        .expect("start runtime");
    let status = runtime.status_refreshed().await;
    assert_eq!(status.mode, ProxyMode::Auto);
    assert_eq!(status.source, ProxySource::System);
    assert_eq!(
        status.effective_url.as_deref(),
        Some("http://127.0.0.1:6152")
    );

    let saved = runtime
        .update_settings(ProxySettings {
            mode: ProxyMode::Manual,
            manual_url: Some("socks5://u:p@127.0.0.1:1080".to_owned()),
        })
        .await
        .expect("save manual");
    assert_eq!(saved.mode, ProxyMode::Manual);
    assert_eq!(
        saved.manual_url.as_deref(),
        Some("socks5://u:p@127.0.0.1:1080")
    );
    assert_eq!(saved.source, ProxySource::Manual);
    let loaded =
        ProxySettings::load_from(&ProxySettings::path_in(directory.path())).expect("load settings");
    assert_eq!(loaded.mode, ProxyMode::Manual);
    assert_eq!(loaded.manual_url, saved.manual_url);

    let rejected = runtime
        .update_settings(ProxySettings {
            mode: ProxyMode::Manual,
            manual_url: Some("https://proxy.example:443".to_owned()),
        })
        .await;
    assert!(rejected.is_err());
    assert_eq!(
        ProxySettings::load_from(&ProxySettings::path_in(directory.path()))
            .expect("unchanged settings")
            .manual_url,
        saved.manual_url
    );

    let auto = runtime
        .update_settings(ProxySettings {
            mode: ProxyMode::Auto,
            manual_url: Some("http://ignored:1".to_owned()),
        })
        .await
        .expect("auto mode");
    assert_eq!(auto.manual_url, None);
    assert_eq!(auto.source, ProxySource::System);

    let parsed = ProxyEndpoint::parse("socks5://127.0.0.1").expect("default socks port");
    assert_eq!(parsed.port, 1080);
}

#[tokio::test]
async fn proxy_env_overlays_child_processes_with_relay_and_loopback_bypass() {
    let env = braid_core::proxy::ProxyEnv::for_relay("http://127.0.0.1:45123");
    let mut command = tokio::process::Command::new("/bin/sh");
    command
        .args([
            "-c",
            "printf '%s|%s|%s|%s' \"$HTTPS_PROXY\" \"$HTTP_PROXY\" \"$NO_PROXY\" \"$https_proxy\"",
        ])
        .env("HTTPS_PROXY", "http://should-be-overridden:1")
        .env("NO_PROXY", "*");
    env.apply_tokio(&mut command);
    let output = command.output().await.expect("run child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "http://127.0.0.1:45123|http://127.0.0.1:45123|localhost,127.0.0.1,::1|http://127.0.0.1:45123"
    );
}
