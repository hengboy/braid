//! Client-mode transport for the `braid` CLI: host discovery, authenticated HTTP and JSON-RPC
//! over the existing `/ws/rpc` surface. No command logic runs in the host process.

use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use braid_protocol::{MIN_COMPATIBLE_PROTOCOL, PROTOCOL_VERSION, WS_SUBPROTOCOL};

/// Structured CLI failure rendered as `{"ok":false,"error":{...}}`.
#[derive(Debug)]
pub struct CliError {
    pub code: String,
    pub message: String,
}

impl CliError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    fn auth(message: impl Into<String>) -> Self {
        Self::new("unauthenticated", message)
    }

    fn transport(message: impl Into<String>) -> Self {
        Self::new("transport_error", message)
    }
}

/// Resolved connection details of the running host.
#[derive(Clone, Debug)]
pub struct HostEndpoint {
    pub base_url: String,
    pub token: String,
}

impl HostEndpoint {
    pub fn ws_url(&self) -> String {
        let base = self.base_url.trim_end_matches('/');
        if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}/ws/rpc")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}/ws/rpc")
        } else if base.starts_with("ws://") || base.starts_with("wss://") {
            format!("{base}/ws/rpc")
        } else {
            format!("ws://{base}/ws/rpc")
        }
    }

    /// Resolve the host from the environment, the local CLI control descriptor, or the headless
    /// secret file. Credentials are read only for this process and never printed.
    pub fn discover(data_dir: &Path) -> Result<Self, CliError> {
        Self::discover_with_overrides(data_dir, None, None)
    }

    /// Resolve the host with optional explicit URL/token overrides. Each override is independent:
    /// supplying a token still resolves the URL from the environment/control descriptor/default.
    pub fn discover_with_overrides(
        data_dir: &Path,
        url_override: Option<&str>,
        token_override: Option<&str>,
    ) -> Result<Self, CliError> {
        let control_path = data_dir.join("cli-control.json");
        let control = std::fs::read_to_string(&control_path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let control_url = control
            .as_ref()
            .and_then(|value| value.get("url"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let control_token = control
            .as_ref()
            .and_then(|value| value.get("token"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let secret_token = std::fs::read_to_string(data_dir.join("secret"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| {
                value
                    .get("auth_token")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });

        let base_url = url_override
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("BRAID_HOST_URL")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .or(control_url)
            .unwrap_or_else(|| "http://127.0.0.1:7420".to_owned());
        let token = token_override
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("BRAID_TOKEN")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .or(control_token)
            .or(secret_token)
            .ok_or_else(|| {
                CliError::auth(
                    "no Braid credential found: set BRAID_TOKEN, enable the desktop CLI control \
                     channel, or run a headless host with a stored auth token",
                )
            })?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            token,
        })
    }
}

/// Authenticated HTTP client restricted to loopback/local Braid endpoints without redirects.
pub struct Http {
    client: reqwest::Client,
    endpoint: HostEndpoint,
}

impl Http {
    pub fn new(endpoint: HostEndpoint) -> Result<Self, CliError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| CliError::transport(format!("build HTTP client: {error}")))?;
        Ok(Self { client, endpoint })
    }

    pub async fn get(&self, path: &str) -> Result<Value, CliError> {
        self.request(reqwest::Method::GET, path, None).await
    }

    pub async fn post(&self, path: &str, body: Option<Value>) -> Result<Value, CliError> {
        self.request(reqwest::Method::POST, path, body).await
    }

    pub async fn delete(&self, path: &str) -> Result<Value, CliError> {
        self.request(reqwest::Method::DELETE, path, None).await
    }

    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, CliError> {
        let url = format!("{}{}", self.endpoint.base_url, path);
        let mut request = self
            .client
            .request(method, url)
            .bearer_auth(&self.endpoint.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .map_err(|error| CliError::transport(format!("HTTP request failed: {error}")))?;
        decode_response(response).await
    }
}

async fn decode_response(response: reqwest::Response) -> Result<Value, CliError> {
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|error| CliError::transport(format!("read HTTP response: {error}")))?;
    if status.is_success() {
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        return serde_json::from_slice(&bytes)
            .map_err(|error| CliError::transport(format!("invalid JSON response: {error}")));
    }
    if let Ok(body) = serde_json::from_slice::<Value>(&bytes)
        && let Some(error) = body.get("error").or(Some(&body))
    {
        let code = error
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("http_error");
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return Err(CliError::new(code, message));
    }
    let text = String::from_utf8_lossy(&bytes);
    Err(CliError::new(
        "http_error",
        format!("HTTP {status}: {}", text.trim()),
    ))
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// One JSON-RPC control connection to a running host, authenticated with `auth.<token>`.
pub struct RpcSession {
    socket: Socket,
    next_id: u64,
    descriptor: Value,
}

impl RpcSession {
    pub async fn connect(endpoint: &HostEndpoint) -> Result<Self, CliError> {
        let ws_url = endpoint.ws_url();
        let mut request = ws_url
            .as_str()
            .into_client_request()
            .map_err(|error| CliError::transport(format!("build WebSocket request: {error}")))?;
        let protocols = format!("{WS_SUBPROTOCOL}, auth.{}", endpoint.token);
        request.headers_mut().insert(
            "Sec-WebSocket-Protocol",
            HeaderValue::from_str(&protocols)
                .map_err(|error| CliError::transport(format!("invalid token header: {error}")))?,
        );
        let (socket, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .map_err(|_| CliError::transport("timed out connecting to the Braid control socket"))?
        .map_err(|error| {
            let text = error.to_string();
            if text.contains("401") || text.contains("403") {
                CliError::auth(
                    "the Braid host refused the credential; check the CLI control channel or token",
                )
            } else {
                CliError::transport(format!("WebSocket connection failed: {error}"))
            }
        })?;
        let mut session = Self {
            socket,
            next_id: 1,
            descriptor: Value::Null,
        };
        let hello = session
            .request(
                "session.hello",
                json!({
                    "client_name": "braid-cli",
                    "protocol_version": PROTOCOL_VERSION,
                    "min_compatible_protocol": MIN_COMPATIBLE_PROTOCOL,
                }),
            )
            .await?;
        session.descriptor = hello.get("host").cloned().unwrap_or(Value::Null);
        Ok(session)
    }

    pub fn descriptor(&self) -> &Value {
        &self.descriptor
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value, CliError> {
        let id = self.next_id;
        self.next_id += 1;
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .map_err(|error| CliError::transport(format!("send RPC request: {error}")))?;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(CliError::transport("timed out waiting for host response"));
            }
            let message = tokio::time::timeout(remaining, self.socket.next())
                .await
                .map_err(|_| CliError::transport("timed out waiting for host response"))?
                .ok_or_else(|| CliError::transport("host closed the control socket"))?
                .map_err(|error| CliError::transport(format!("read RPC frame: {error}")))?;
            match message {
                Message::Text(text) => {
                    let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                        continue;
                    };
                    if value.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = value.get("error") {
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("RPC command failed");
                        return Err(CliError::new(rpc_error_code(message), message));
                    }
                    let result = value.get("result").cloned().unwrap_or(Value::Null);
                    return unwrap_command_response(result);
                }
                Message::Ping(payload) => {
                    let _ = self.socket.send(Message::Pong(payload)).await;
                }
                Message::Close(_) => {
                    return Err(CliError::transport("host closed the control socket"));
                }
                _ => {}
            }
        }
    }

    pub async fn subscribe_snapshot(&mut self, thread_id: &str) -> Result<Value, CliError> {
        self.request(
            "thread_subscribe",
            json!({ "thread_id": thread_id, "last_seq": 0 }),
        )
        .await
    }

    pub async fn wait_thread(
        &mut self,
        thread_id: &str,
        timeout: Duration,
    ) -> Result<Value, CliError> {
        let deadline = Instant::now() + timeout;
        loop {
            let snapshot = self.subscribe_snapshot(thread_id).await?;
            if thread_settled(&snapshot) {
                let thread = &snapshot["thread"];
                let turns = snapshot
                    .get("turns")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let last = turns.last().cloned().unwrap_or(Value::Null);
                return Ok(json!({
                    "thread_id": thread.get("thread_id").and_then(Value::as_str).unwrap_or(thread_id),
                    "status": thread.get("status").and_then(Value::as_str).unwrap_or("idle"),
                    "last_turn": last,
                }));
            }
            if Instant::now() >= deadline {
                return Err(CliError::new(
                    "timeout",
                    format!("thread `{thread_id}` did not become idle before the timeout"),
                ));
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
}

fn rpc_error_code(message: &str) -> &'static str {
    if message.starts_with("validation_failed") {
        "validation_failed"
    } else if message.starts_with("not_found") {
        "not_found"
    } else if message.starts_with("invalid_state") {
        "invalid_state"
    } else if message.starts_with("forbidden") {
        "forbidden"
    } else if message.starts_with("unauthenticated") {
        "unauthenticated"
    } else {
        "rpc_error"
    }
}

/// Unwraps a `CommandResponse` receipt so CLI commands return their payload directly, while
/// converting a rejected receipt into a structured error.
fn unwrap_command_response(result: Value) -> Result<Value, CliError> {
    if result.get("command_id").is_none() || result.get("status").is_none() {
        return Ok(result);
    }
    match result.get("status").and_then(Value::as_str) {
        Some("accepted") | Some("already_accepted") => {
            Ok(result.get("data").cloned().unwrap_or(Value::Null))
        }
        _ => {
            let error = result.get("error").cloned().unwrap_or(Value::Null);
            let code = error
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("rejected")
                .to_owned();
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("host rejected the command")
                .to_owned();
            Err(CliError::new(code, message))
        }
    }
}

/// Whether a thread snapshot has no running, queued or waiting work left.
fn thread_settled(snapshot: &Value) -> bool {
    let status = snapshot
        .pointer("/thread/status")
        .and_then(Value::as_str)
        .unwrap_or("idle");
    if status != "idle" {
        return false;
    }
    if snapshot
        .get("queued_turns")
        .and_then(Value::as_array)
        .is_some_and(|turns| !turns.is_empty())
    {
        return false;
    }
    let turns = snapshot
        .get("turns")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    !turns.iter().any(|turn| {
        matches!(
            turn.get("status").and_then(Value::as_str),
            Some("queued" | "preparing" | "running" | "waiting_approval")
        )
    })
}

/// Percent-encode one path segment without adding a URL crate dependency.
pub fn segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
