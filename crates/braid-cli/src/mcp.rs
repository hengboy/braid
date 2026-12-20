//! `braid mcp`: a zero-dependency stdio-to-HTTP proxy for the host's Streamable HTTP `/mcp`.
//!
//! The proxy reads standard MCP JSON-RPC lines from stdin, forwards each frame to the loopback
//! Braid host with the scoped `BRAID_BROWSER_TOKEN`, and writes only JSON-RPC responses to stdout.
//! Every diagnostic goes to stderr. Credentials come only from environment variables; no token is
//! ever accepted as a command-line argument, so it cannot leak through the process table.

use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const ENV_HOST_URL: &str = "BRAID_HOST_URL";
const ENV_BROWSER_TOKEN: &str = "BRAID_BROWSER_TOKEN";
const ENV_BROWSER_ACTOR: &str = "BRAID_BROWSER_ACTOR";
const ENV_PROJECT_ID: &str = "BRAID_PROJECT_ID";

/// Forward stdin MCP frames to the host `/mcp` endpoint until stdin closes.
pub fn run_mcp() -> Result<()> {
    let host_url = std::env::var(ENV_HOST_URL)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .context("BRAID_HOST_URL is required for `braid mcp`")?;
    let token = std::env::var(ENV_BROWSER_TOKEN)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .context("BRAID_BROWSER_TOKEN is required for `braid mcp`")?;
    let endpoint = mcp_endpoint(&host_url);
    let parsed = ParsedEndpoint::parse(&endpoint)?;
    let actor = std::env::var(ENV_BROWSER_ACTOR).unwrap_or_else(|_| "agent".to_owned());
    let project = std::env::var(ENV_PROJECT_ID).unwrap_or_default();
    eprintln!("braid mcp: forwarding stdio MCP to {endpoint} (actor={actor}, project={project})");

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let line = line.context("read stdin")?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let id = serde_json::from_str::<Value>(trimmed)
            .ok()
            .and_then(|value| value.get("id").cloned());
        match post_json(&parsed, &token, trimmed) {
            Ok((status, body)) => {
                if body.trim().is_empty() {
                    if status == 202 || id.is_none() {
                        continue;
                    }
                    if let Some(id) = id {
                        write_rpc_error(
                            &mut out,
                            id,
                            -32000,
                            &format!("host returned empty response with status {status}"),
                        )?;
                    }
                    continue;
                }
                if !(200..300).contains(&status) {
                    if let Some(id) = id {
                        write_rpc_error(
                            &mut out,
                            id,
                            -32000,
                            &format!("host returned status {status}: {}", body.trim()),
                        )?;
                    } else {
                        eprintln!("braid mcp: host returned status {status}: {}", body.trim());
                    }
                    continue;
                }
                let rendered = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|value| serde_json::to_string(&value).ok())
                    .unwrap_or_else(|| body.trim().to_owned());
                writeln!(out, "{rendered}").context("write stdout")?;
                out.flush().context("flush stdout")?;
            }
            Err(error) => {
                eprintln!("braid mcp: host request failed: {error:#}");
                if let Some(id) = id {
                    write_rpc_error(
                        &mut out,
                        id,
                        -32000,
                        &format!("host request failed: {error}"),
                    )?;
                }
            }
        }
    }
    eprintln!("braid mcp: stdin closed, exiting");
    Ok(())
}

fn write_rpc_error(out: &mut impl Write, id: Value, code: i64, message: &str) -> Result<()> {
    let frame = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    });
    writeln!(out, "{frame}").context("write stdout")?;
    out.flush().context("flush stdout")?;
    Ok(())
}

fn mcp_endpoint(host_url: &str) -> String {
    let trimmed = host_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/mcp") {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/mcp")
    }
}

struct ParsedEndpoint {
    host: String,
    port: u16,
    path: String,
}

impl ParsedEndpoint {
    fn parse(url: &str) -> Result<Self> {
        let rest = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://").map(|_| url))
            .unwrap_or(url);
        if url.starts_with("https://") {
            bail!("`braid mcp` forwards over loopback HTTP only; use an http:// BRAID_HOST_URL");
        }
        let rest = url.strip_prefix("http://").unwrap_or(rest);
        let (authority, path) = match rest.split_once('/') {
            Some((authority, tail)) => (authority, format!("/{tail}")),
            None => (rest, "/mcp".to_owned()),
        };
        if authority.is_empty() {
            bail!("BRAID_HOST_URL has no host");
        }
        let (host, port) = if authority.starts_with('[') {
            let end = authority
                .find(']')
                .context("invalid IPv6 host in BRAID_HOST_URL")?;
            let host = authority[..=end].to_owned();
            let port = authority[end + 1..]
                .strip_prefix(':')
                .map(|value| value.parse::<u16>())
                .transpose()?
                .unwrap_or(80);
            (host, port)
        } else {
            match authority.split_once(':') {
                Some((host, port)) => (host.to_owned(), port.parse::<u16>()?),
                None => (authority.to_owned(), 80),
            }
        };
        Ok(Self { host, port, path })
    }
}

fn post_json(endpoint: &ParsedEndpoint, token: &str, body: &str) -> Result<(u16, String)> {
    let address = format!("{}:{}", endpoint.host, endpoint.port);
    let mut stream =
        TcpStream::connect(&address).with_context(|| format!("connect to {address}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(330)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;

    let request = format!(
        "POST {} HTTP/1.1\r\n\
         Host: {}:{}\r\n\
         Authorization: Bearer {}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {}",
        endpoint.path,
        endpoint.host,
        endpoint.port,
        token,
        body.len(),
        body
    );
    stream
        .write_all(request.as_bytes())
        .context("write HTTP request")?;
    stream.flush().ok();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).context("read HTTP response")?;
    let (status, headers, payload) = parse_http_response(&raw)?;
    let decoded = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked(payload)?
    } else {
        payload.to_vec()
    };
    let body = String::from_utf8_lossy(&decoded).into_owned();
    Ok((status, body))
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, String, &[u8])> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .context("malformed HTTP response from host")?;
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().context("missing HTTP status line")?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .context("missing HTTP status code")?
        .parse::<u16>()?;
    let headers = lines.collect::<Vec<_>>().join("\r\n");
    Ok((status, headers, &raw[split + 4..]))
}

fn decode_chunked(mut payload: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = payload
            .windows(2)
            .position(|window| window == b"\r\n")
            .context("malformed chunked response")?;
        let size_line = String::from_utf8_lossy(&payload[..line_end]);
        let size = usize::from_str_radix(size_line.trim().split(';').next().unwrap_or("0"), 16)
            .context("invalid chunk size")?;
        payload = &payload[line_end + 2..];
        if size == 0 {
            break;
        }
        if payload.len() < size + 2 {
            bail!("truncated chunked response");
        }
        out.extend_from_slice(&payload[..size]);
        payload = &payload[size + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{ParsedEndpoint, decode_chunked, mcp_endpoint};

    #[test]
    fn endpoint_normalization_appends_mcp_once() {
        assert_eq!(
            mcp_endpoint("http://127.0.0.1:7420"),
            "http://127.0.0.1:7420/mcp"
        );
        assert_eq!(
            mcp_endpoint("http://127.0.0.1:7420/"),
            "http://127.0.0.1:7420/mcp"
        );
        assert_eq!(
            mcp_endpoint("http://127.0.0.1:7420/mcp"),
            "http://127.0.0.1:7420/mcp"
        );
    }

    #[test]
    fn endpoint_parsing_and_chunk_decoding_work() {
        let endpoint = ParsedEndpoint::parse("http://127.0.0.1:7420/mcp").expect("parse");
        assert_eq!(endpoint.host, "127.0.0.1");
        assert_eq!(endpoint.port, 7420);
        assert_eq!(endpoint.path, "/mcp");
        let decoded = decode_chunked(b"4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n").expect("chunks");
        assert_eq!(String::from_utf8(decoded).unwrap(), "{\"a\":1}");
    }
}
