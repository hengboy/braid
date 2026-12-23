//! Safe discovery of local loopback development servers.
//!
//! Probes a bounded set of common local development ports (plus ports already allowed by a
//! browser space) on `127.0.0.1` using short-timeout concurrent TCP connects followed by a
//! strictly read-only `GET /` capped at 16 KiB to extract an HTML `<title>`. Android emulator
//! ports (`5554..=5585`), privileged ports (`< 1024`), non-HTTP services, timeouts and the host's
//! own listen port are skipped silently.

use std::collections::{BTreeSet, HashSet};
use std::time::Duration;

use braid_protocol::browser::AllowLocalServerRequest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use url::{Host, Url};

use crate::error::{BrowserError, BrowserResult};

/// Well-known local web development ports probed during discovery.
pub const DEFAULT_DEV_PORTS: &[u16] = &[
    3000, 3001, 3002, 4000, 4173, 4200, 4321, 5000, 5173, 5174, 5175, 5500, 8000, 8080, 8081, 8443,
    8888, 9000,
];

/// First port of the Android emulator console/ADB range excluded from probing.
pub const ANDROID_EMULATOR_PORT_START: u16 = 5554;
/// Last port (inclusive) of the Android emulator console/ADB range excluded from probing.
pub const ANDROID_EMULATOR_PORT_END: u16 = 5585;

/// In-memory TTL for cached local server discovery results.
pub const LOCAL_SERVERS_CACHE_TTL: Duration = Duration::from_secs(10);

/// Maximum wait for one loopback TCP connect.
const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(120);
/// Maximum wait for the read-only HTTP `GET /` probe after connect.
const PROBE_HTTP_TIMEOUT: Duration = Duration::from_millis(250);
/// Hard cap on response bytes read from any probed port.
const PROBE_MAX_RESPONSE_BYTES: usize = 16 * 1024;

/// Discovered local loopback web server prior to applying a space's `allowed` status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbedLocalServer {
    pub port: u16,
    pub url: String,
    pub origin: String,
    pub title: String,
    pub process_name: Option<String>,
}

/// Returns whether `port` must be skipped during local development server discovery.
pub fn is_excluded_local_port(port: u16, excluded_ports: &HashSet<u16>) -> bool {
    port < 1024
        || (ANDROID_EMULATOR_PORT_START..=ANDROID_EMULATOR_PORT_END).contains(&port)
        || excluded_ports.contains(&port)
}

/// Detect the host's own listen port(s) from standard environment variables, when set.
pub fn detect_host_listen_ports() -> HashSet<u16> {
    let mut ports = HashSet::new();
    for key in ["BRAID_LISTEN_PORT", "BRAID_PORT"] {
        if let Ok(raw) = std::env::var(key)
            && let Ok(port) = raw.trim().parse::<u16>()
            && port > 0
        {
            ports.insert(port);
        }
    }
    if let Ok(raw) = std::env::var("BRAID_HOST_URL")
        && let Ok(url) = Url::parse(raw.trim())
        && let Some(port) = url.port_or_known_default()
    {
        ports.insert(port);
    }
    ports
}

/// Build the deduplicated, sorted list of candidate loopback ports to probe.
pub fn candidate_ports(allowed_localhost_ports: &[u16], excluded_ports: &HashSet<u16>) -> Vec<u16> {
    let mut ports = BTreeSet::new();
    for &port in DEFAULT_DEV_PORTS {
        if !is_excluded_local_port(port, excluded_ports) {
            ports.insert(port);
        }
    }
    for &port in allowed_localhost_ports {
        if !is_excluded_local_port(port, excluded_ports) {
            ports.insert(port);
        }
    }
    ports.into_iter().collect()
}

/// Concurrently probe `ports` on `127.0.0.1` and return responding HTTP web servers sorted by port.
pub async fn probe_local_servers(
    ports: &[u16],
    excluded_ports: &HashSet<u16>,
) -> Vec<ProbedLocalServer> {
    let mut unique = BTreeSet::new();
    for &port in ports {
        if !is_excluded_local_port(port, excluded_ports) {
            unique.insert(port);
        }
    }

    let mut set = JoinSet::new();
    for port in unique {
        set.spawn(async move { probe_single_port(port).await });
    }

    let mut discovered = Vec::new();
    while let Some(result) = set.join_next().await {
        if let Ok(Some(entry)) = result {
            discovered.push(entry);
        }
    }
    discovered.sort_by_key(|entry| entry.port);
    discovered
}

/// Probe a single port on `127.0.0.1` with a short timeout and a read-only `GET /`.
pub async fn probe_single_port(port: u16) -> Option<ProbedLocalServer> {
    let mut stream = tokio::time::timeout(
        PROBE_CONNECT_TIMEOUT,
        TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .ok()?
    .ok()?;

    let raw = tokio::time::timeout(PROBE_HTTP_TIMEOUT, send_readonly_get(&mut stream, port))
        .await
        .ok()??;

    parse_http_probe(port, &raw)
}

async fn send_readonly_get(stream: &mut TcpStream, port: u16) -> Option<Vec<u8>> {
    let request = format!(
        "GET / HTTP/1.1\r\n\
         Host: localhost:{port}\r\n\
         User-Agent: braid-local-probe/1\r\n\
         Accept: text/html,application/xhtml+xml;q=0.9,*/*;q=0.1\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.ok()?;
    let _ = stream.flush().await;

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    while buf.len() < PROBE_MAX_RESPONSE_BYTES {
        let remaining = PROBE_MAX_RESPONSE_BYTES - buf.len();
        let read_len = remaining.min(chunk.len());
        match stream.read(&mut chunk[..read_len]).await {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if looks_complete_for_title(&buf) {
                    break;
                }
            }
            Err(_) => {
                if buf.is_empty() {
                    return None;
                }
                break;
            }
        }
    }
    if buf.is_empty() { None } else { Some(buf) }
}

fn looks_complete_for_title(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let lower = text.to_ascii_lowercase();
    lower.contains("</title>") || lower.contains("</head>")
}

fn parse_http_probe(port: u16, raw: &[u8]) -> Option<ProbedLocalServer> {
    if !(raw.starts_with(b"HTTP/1.0 ")
        || raw.starts_with(b"HTTP/1.1 ")
        || raw.starts_with(b"HTTP/2 "))
    {
        return None;
    }

    let text = String::from_utf8_lossy(raw);
    let (headers_part, body) = match text.split_once("\r\n\r\n") {
        Some((h, b)) => (h, b),
        None => match text.split_once("\n\n") {
            Some((h, b)) => (h, b),
            None => (text.as_ref(), ""),
        },
    };

    let status_line = headers_part.lines().next()?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse::<u16>().ok())?;
    if !(100..600).contains(&status_code) {
        return None;
    }

    let mut content_type = String::new();
    for line in headers_part.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-type")
        {
            content_type = value.trim().to_ascii_lowercase();
        }
    }

    let is_html = content_type.contains("text/html")
        || content_type.contains("application/xhtml+xml")
        || body_looks_html(body);
    let is_redirect = (300..400).contains(&status_code);
    let is_plain_text = content_type.starts_with("text/");
    let is_https_hint = status_code == 400
        && (body.to_ascii_lowercase().contains("https")
            || body.to_ascii_lowercase().contains("tls")
            || body.to_ascii_lowercase().contains("ssl"));

    if !is_html && !is_redirect && !is_plain_text && !is_https_hint {
        return None;
    }

    let scheme = if is_https_hint { "https" } else { "http" };
    let origin = format!("{scheme}://localhost:{port}");
    let title = extract_html_title(body).unwrap_or_else(|| format!("localhost:{port}"));

    Some(ProbedLocalServer {
        port,
        url: origin.clone(),
        origin,
        title,
        process_name: None,
    })
}

fn body_looks_html(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("<html")
        || lower.contains("<!doctype html")
        || lower.contains("<head")
        || lower.contains("<title")
        || lower.contains("<body")
}

/// Extract and normalize the `<title>...</title>` text from an HTML snippet.
pub fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start_tag = lower.find("<title")?;
    let after_tag = &html[start_tag + 6..];
    let after_tag_lower = &lower[start_tag + 6..];
    // Reject tags like `<titlebar>`.
    if let Some(first) = after_tag_lower.chars().next()
        && !matches!(first, '>' | ' ' | '\t' | '\r' | '\n' | '/')
    {
        return None;
    }
    let open_end = after_tag_lower.find('>')?;
    let content_start = open_end + 1;
    let close_offset = after_tag_lower[content_start..].find("</title")?;
    let raw_title = &after_tag[content_start..content_start + close_offset];
    let decoded = decode_basic_html_entities(raw_title);
    let collapsed = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }
    let capped: String = trimmed.chars().take(120).collect();
    Some(capped)
}

fn decode_basic_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

/// Validate an [`AllowLocalServerRequest`] and return `(port, trusted_origins)` strictly scoped to
/// loopback (`localhost` / `127.0.0.1` / `[::1]` / `*.localhost`) on ports `1024..=65535`.
pub fn validate_allow_local_server(
    request: &AllowLocalServerRequest,
) -> BrowserResult<(u16, Vec<String>)> {
    let port = request.port;
    if port < 1024 {
        return Err(BrowserError::InvalidRequest(format!(
            "local server port must be in 1024..=65535, got {port}"
        )));
    }
    let mut origins = vec![
        format!("http://localhost:{port}"),
        format!("http://127.0.0.1:{port}"),
    ];
    if let Some(raw_origin) = request
        .origin
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let parsed = Url::parse(raw_origin).map_err(|_| {
            BrowserError::InvalidRequest(format!("invalid local server origin `{raw_origin}`"))
        })?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(BrowserError::InvalidRequest(
                "local server origin must use http or https".to_owned(),
            ));
        }
        let is_loopback_host = match parsed.host() {
            Some(Host::Domain(domain)) => {
                let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
                normalized == "localhost" || normalized.ends_with(".localhost")
            }
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => {
                ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
            None => false,
        };
        if !is_loopback_host {
            return Err(BrowserError::PolicyDenied(format!(
                "local server origin must target localhost or 127.0.0.1, got `{raw_origin}`"
            )));
        }
        if parsed.port_or_known_default() != Some(port) {
            return Err(BrowserError::InvalidRequest(format!(
                "local server origin `{raw_origin}` port does not match requested port {port}"
            )));
        }
        let canonical = format!(
            "{}://{}:{}",
            parsed.scheme(),
            parsed
                .host_str()
                .unwrap_or("localhost")
                .trim_end_matches('.')
                .to_ascii_lowercase(),
            port
        );
        if !origins.contains(&canonical) {
            origins.push(canonical);
        }
    }
    Ok((port, origins))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn extract_html_title_handles_case_whitespace_and_entities() {
        assert_eq!(
            extract_html_title(
                "<html><head><TITLE>  Vite &amp; React \n Dev  </TITLE></head></html>"
            )
            .as_deref(),
            Some("Vite & React Dev")
        );
        assert_eq!(
            extract_html_title("<title data-rh=\"true\">My &#39;App&#39;</title>").as_deref(),
            Some("My 'App'")
        );
        assert_eq!(extract_html_title("<title>   </title>"), None);
        assert_eq!(extract_html_title("<titlebar>Ignored</titlebar>"), None);
        assert_eq!(
            extract_html_title("<html><body>No title</body></html>"),
            None
        );
    }

    #[test]
    fn candidate_ports_excludes_emulator_privileged_and_host_ports() {
        let mut excluded = HashSet::new();
        excluded.insert(5173);
        let ports = candidate_ports(&[80, 5555, 5585, 6123, 5173], &excluded);
        assert!(!ports.contains(&80));
        assert!(!ports.contains(&5555));
        assert!(!ports.contains(&5585));
        assert!(!ports.contains(&5173));
        assert!(ports.contains(&6123));
        assert!(ports.contains(&3000));
    }

    #[test]
    fn validate_allow_local_server_enforces_loopback_and_port_bounds() {
        assert!(
            validate_allow_local_server(&AllowLocalServerRequest {
                port: 80,
                origin: None,
            })
            .is_err()
        );

        assert!(
            validate_allow_local_server(&AllowLocalServerRequest {
                port: 3000,
                origin: Some("http://192.168.1.5:3000".to_owned()),
            })
            .is_err()
        );

        assert!(
            validate_allow_local_server(&AllowLocalServerRequest {
                port: 3000,
                origin: Some("http://169.254.169.254:3000".to_owned()),
            })
            .is_err()
        );

        assert!(
            validate_allow_local_server(&AllowLocalServerRequest {
                port: 3000,
                origin: Some("http://localhost:4000".to_owned()),
            })
            .is_err()
        );

        let (port, origins) = validate_allow_local_server(&AllowLocalServerRequest {
            port: 8443,
            origin: Some("https://localhost:8443".to_owned()),
        })
        .expect("loopback https origin with matching port should succeed");
        assert_eq!(port, 8443);
        assert_eq!(
            origins,
            vec![
                "http://localhost:8443",
                "http://127.0.0.1:8443",
                "https://localhost:8443",
            ]
        );
    }

    #[tokio::test]
    async fn probe_local_servers_extracts_html_title_and_skips_non_http_and_timeouts() {
        // 1. HTML dev server returning a <title>.
        let html_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let html_port = html_listener.local_addr().unwrap().port();
        let html_task = tokio::spawn(async move {
            if let Ok((mut socket, _)) = html_listener.accept().await {
                let mut req_buf = [0u8; 512];
                let _ = socket.read(&mut req_buf).await;
                let body = "<!doctype html><html><head><title>Braid &amp; Dev</title></head><body>Hi</body></html>";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        // 2. Non-HTTP TCP listener (e.g. Redis-like banner).
        let raw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let raw_port = raw_listener.local_addr().unwrap().port();
        let raw_task = tokio::spawn(async move {
            if let Ok((mut socket, _)) = raw_listener.accept().await {
                let mut req_buf = [0u8; 512];
                let _ = socket.read(&mut req_buf).await;
                let _ = socket.write_all(b"-ERR unknown command 'GET'\r\n").await;
            }
        });

        // 3. Stalled listener that never responds (verifies short timeout skip).
        let stall_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stall_port = stall_listener.local_addr().unwrap().port();
        let stall_task = tokio::spawn(async move {
            if let Ok((_socket, _)) = stall_listener.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        let discovered =
            probe_local_servers(&[html_port, raw_port, stall_port], &HashSet::new()).await;

        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].port, html_port);
        assert_eq!(discovered[0].url, format!("http://localhost:{html_port}"));
        assert_eq!(
            discovered[0].origin,
            format!("http://localhost:{html_port}")
        );
        assert_eq!(discovered[0].title, "Braid & Dev");

        html_task.abort();
        raw_task.abort();
        stall_task.abort();
    }
}
