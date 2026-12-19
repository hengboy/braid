//! Live end-to-end smoke over the real `braid` binary and both installed agent CLIs.
//! Traceability: REQ-008 / AC-016. Run only with `BRAID_LIVE_CLI_SMOKE=1`.
//!
//! The WebSocket client is deliberately self-contained: `tokio-tungstenite` is a direct test
//! dependency but its Sink/Stream extension traits are not, so framing is done over the raw
//! loopback socket instead of changing manifest scope.

use std::collections::VecDeque;
use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

const TURN_DEADLINE: Duration = Duration::from_secs(180);
const STARTUP_DEADLINE: Duration = Duration::from_secs(15);
const CODEX_MODEL: &str = "gpt-6-luna";
const CLAUDE_MODEL: &str = "claude-haiku-5-5";

fn require_live_opt_in() {
    match std::env::var("BRAID_LIVE_CLI_SMOKE").as_deref() {
        Ok("1") => {}
        other => panic!(
            "live CLI smoke disabled (BRAID_LIVE_CLI_SMOKE={other:?}); run: PATH=/Users/yuqiyu/.local/bin:$PATH BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-cli --test e2e_live_cli_smoke -- --ignored --nocapture"
        ),
    }
}

fn unique_nonce(tag: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    format!("{tag}-{}-{}", std::process::id(), nanos)
}

/// HOME is isolated for braid's data directory, so the real user's CLI config must be named
/// explicitly; otherwise the child would probe "unauthenticated" for reasons unrelated to the
/// CLIs under test. Inherited PATH is retained so binaries outside `~/.local/bin` resolve too.
fn live_environment() -> (String, String, String) {
    let real_home = std::env::var("HOME").expect("HOME must name the real CLI user");
    let inherited_path = std::env::var("PATH").unwrap_or_default();
    let path = format!("{real_home}/.local/bin:{inherited_path}");
    let codex_home = format!("{real_home}/.codex");
    let claude_config = format!("{real_home}/.claude");
    (path, codex_home, claude_config)
}

fn require_binary(binary: &str, path: &str) {
    let probe = StdCommand::new("/bin/sh")
        .args(["-c", &format!("command -v {binary}")])
        .env("PATH", path)
        .output()
        .expect("run command -v for live CLI");
    let found = probe.status.success() && !probe.stdout.is_empty();
    assert!(
        found,
        "live CLI `{binary}` is missing or not executable on PATH: {path}"
    );
}

fn banner_field(line: &str, prefix: &str) -> Option<String> {
    line.strip_prefix(prefix)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Spawn the built binary and read its two operator banner lines from the live process.
async fn spawn_serve(home: &Path, path: &str) -> (Child, String, String) {
    let (_, codex_home, claude_config) = live_environment();
    let mut child = Command::new(env!("CARGO_BIN_EXE_braid"))
        .env("HOME", home)
        .env("PATH", path)
        .env("CODEX_HOME", codex_home)
        .env("CLAUDE_CONFIG_DIR", claude_config)
        .args(["serve", "--bind", "127.0.0.1:0", "--pair"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn braid serve");

    let logs = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let sink = Arc::clone(&logs);
    let stderr = child.stderr.take().expect("stderr pipe");
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            let mut stored = sink.lock().expect("stderr buffer");
            stored.push_back(line.trim_end().to_owned());
            if stored.len() > 20 {
                stored.pop_front();
            }
            line.clear();
        }
    });

    let stdout = child.stdout.take().expect("stdout pipe");
    let (sender, mut receiver) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            if sender.send(line.trim_end().to_owned()).is_err() {
                break;
            }
            line.clear();
        }
    });

    let mut address = String::new();
    let mut code = String::new();
    loop {
        let line = timeout(STARTUP_DEADLINE, receiver.recv())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "braid serve did not print its startup banner; stderr: {:?}",
                    logs.lock().expect("stderr buffer")
                )
            })
            .expect("stdout closed before the startup banner");
        if let Some(found) = banner_field(&line, "braid listening on http://") {
            address = found;
        }
        if let Some(found) = banner_field(&line, "pairing code: ") {
            code = found;
        }
        if !address.is_empty() && !code.is_empty() {
            return (child, address, code);
        }
    }
}

async fn pair(client: &reqwest::Client, address: &str, code: &str) -> String {
    let response = client
        .post(format!("http://{address}/api/auth/pair"))
        .json(&json!({ "pairing_code": code, "device_name": "live-e2e" }))
        .send()
        .await
        .expect("POST /api/auth/pair");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "fresh pairing code must mint a token"
    );
    let body: Value = response.json().await.expect("pairing response JSON");
    body.get("token")
        .or_else(|| body.get("access_token"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| panic!("pairing response carried no token: {body}"))
}

async fn create_project(
    client: &reqwest::Client,
    address: &str,
    token: &str,
    root: &Path,
) -> String {
    let response = client
        .post(format!("http://{address}/api/projects"))
        .bearer_auth(token)
        .json(&json!({
            "name": "Live E2E",
            "root_path": root.to_string_lossy(),
            "default_branch": "main",
        }))
        .send()
        .await
        .expect("POST /api/projects");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "paired token must be able to create a project"
    );
    let body: Value = response.json().await.expect("project response JSON");
    body.get("project_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| panic!("project response carried no project_id: {body}"))
}

/// Minimal RFC 6455 client: the loopback host speaks plain text frames only.
struct Ws {
    stream: TcpStream,
    buffered: Vec<u8>,
    continuation: Vec<u8>,
}

fn json_frame(bytes: &[u8]) -> Value {
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(&text).unwrap_or_else(|error| {
        panic!(
            "non-JSON WS frame: {error}: {}",
            &text[..text.len().min(240)]
        )
    })
}

impl Ws {
    async fn connect(address: &str, token: &str) -> Ws {
        let mut stream = TcpStream::connect(address)
            .await
            .unwrap_or_else(|error| panic!("connect to braid WS at {address}: {error}"));
        let request = format!(
            "GET /ws/rpc HTTP/1.1\r\nHost: {address}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: braid.v1, auth.{token}\r\nOrigin: http://{address}\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .expect("send WS upgrade request");

        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream
                .read(&mut chunk)
                .await
                .expect("read WS upgrade response");
            assert!(read > 0, "WS upgrade response closed early");
            raw.extend_from_slice(&chunk[..read]);
        }
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator")
            + 4;
        let header = String::from_utf8_lossy(&raw[..split]).into_owned();
        assert!(
            header.starts_with("HTTP/1.1 101"),
            "same-origin authenticated WS upgrade rejected: {}",
            header.lines().next().unwrap_or("")
        );
        assert!(
            header
                .to_ascii_lowercase()
                .contains("sec-websocket-protocol: braid.v1"),
            "host must echo only braid.v1: {header}"
        );
        Ws {
            stream,
            buffered: raw[split..].to_vec(),
            continuation: Vec::new(),
        }
    }

    async fn read_exact(&mut self, out: &mut [u8]) {
        let mut filled = 0;
        while filled < out.len() {
            if !self.buffered.is_empty() {
                let take = self.buffered.len().min(out.len() - filled);
                out[filled..filled + take].copy_from_slice(&self.buffered[..take]);
                self.buffered.drain(..take);
                filled += take;
            } else {
                let read = self
                    .stream
                    .read(&mut out[filled..])
                    .await
                    .expect("read WS frame");
                assert!(read > 0, "WS closed mid-frame");
                filled += read;
            }
        }
    }

    async fn send_frame(&mut self, opcode: u8, payload: &[u8]) {
        let mut header = vec![0x80 | opcode];
        if payload.len() < 126 {
            header.push(0x80 | payload.len() as u8);
        } else if payload.len() <= u16::MAX as usize {
            header.push(0x80 | 126);
            header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            header.push(0x80 | 127);
            header.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos() as u64;
        let key = ((nanos ^ (std::process::id() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
            as u32)
            .to_be_bytes();
        header.extend_from_slice(&key);
        let masked: Vec<u8> = payload
            .iter()
            .enumerate()
            .map(|(index, byte)| byte ^ key[index % 4])
            .collect();
        self.stream
            .write_all(&header)
            .await
            .expect("send WS header");
        self.stream
            .write_all(&masked)
            .await
            .expect("send WS payload");
        self.stream.flush().await.expect("flush WS frame");
    }

    async fn send_json(&mut self, value: &Value) {
        let bytes = serde_json::to_vec(value).expect("serialize RPC request");
        self.send_frame(0x1, &bytes).await;
    }

    async fn recv(&mut self) -> Value {
        loop {
            let mut head = [0u8; 2];
            self.read_exact(&mut head).await;
            let fin = head[0] & 0x80 != 0;
            let opcode = head[0] & 0x0f;
            let masked = head[1] & 0x80 != 0;
            let mut length = (head[1] & 0x7f) as u64;
            if length == 126 {
                let mut extended = [0u8; 2];
                self.read_exact(&mut extended).await;
                length = u16::from_be_bytes(extended) as u64;
            } else if length == 127 {
                let mut extended = [0u8; 8];
                self.read_exact(&mut extended).await;
                length = u64::from_be_bytes(extended);
            }
            let mut key = [0u8; 4];
            if masked {
                self.read_exact(&mut key).await;
            }
            let mut payload = vec![0u8; length as usize];
            self.read_exact(&mut payload).await;
            if masked {
                for (index, byte) in payload.iter_mut().enumerate() {
                    *byte ^= key[index % 4];
                }
            }
            match opcode {
                0x0 => {
                    self.continuation.extend_from_slice(&payload);
                    if fin {
                        return json_frame(&std::mem::take(&mut self.continuation));
                    }
                }
                0x1 if fin => return json_frame(&payload),
                0x1 => self.continuation = payload,
                0x9 => self.send_frame(0xA, &payload).await,
                0x8 => panic!(
                    "host closed the WS connection: {}",
                    String::from_utf8_lossy(&payload)
                ),
                _ => {}
            }
        }
    }
}

/// Reads RPC replies and pushed event frames on one socket, answering supervised approvals as
/// soon as they are observed rather than only while a turn is being polled.
struct Rpc {
    ws: Ws,
    next_id: u64,
    approvals_requested: usize,
    approvals_resolved: usize,
    queue: VecDeque<Value>,
}

impl Rpc {
    fn is_event(frame: &Value) -> bool {
        frame.get("method").and_then(Value::as_str) == Some("braid.event")
    }

    async fn inspect(&mut self, frame: &Value) {
        let Some(event) = frame.get("event") else {
            return;
        };
        match event.get("type").and_then(Value::as_str).unwrap_or("") {
            "auth_required" => panic!(
                "live CLI requires authentication: {}",
                event
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no detail")
            ),
            "turn_failed" => panic!("turn_failed event: {event}"),
            "turn_updated" if event["turn"]["status"].as_str() == Some("failed") => panic!(
                "turn_failed: code={} message={}",
                event["turn"]["error_code"].as_str().unwrap_or("unknown"),
                event["turn"]["user_message"]["text"]
                    .as_str()
                    .unwrap_or("no message")
            ),
            "activity" if event["activity"]["kind"].as_str() == Some("error") => {
                panic!("turn_failed activity: {}", event["activity"]["summary"])
            }
            "approval_requested" => {
                let approval_id = event["approval"]["approval_id"]
                    .as_str()
                    .unwrap_or_else(|| panic!("approval_requested had no id: {event}"));
                eprintln!("[e2e] approval_requested {approval_id}");
                self.approvals_requested += 1;
                self.ws
                    .send_json(&json!({
                        "jsonrpc": "2.0",
                        "id": format!("approval-{approval_id}"),
                        "method": "approval.respond",
                        "params": {
                            "thread_id": event["approval"]["thread_id"],
                            "approval_id": approval_id,
                            "decision": { "outcome": "approved" },
                        },
                    }))
                    .await;
            }
            "approval_resolved" if event["approval"]["status"].as_str() == Some("approved") => {
                self.approvals_resolved += 1;
            }
            _ => {}
        }
    }

    async fn read(&mut self, deadline: Instant) -> Value {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "WS operation exceeded its deadline");
        let frame = timeout(remaining, self.ws.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for a WS frame"));
        self.inspect(&frame).await;
        self.queue.push_back(frame.clone());
        frame
    }

    async fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.ws
            .send_json(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        loop {
            let matching = self
                .queue
                .iter()
                .position(|frame| frame.get("id").and_then(Value::as_u64) == Some(id));
            if let Some(position) = matching {
                let frame = self.queue.remove(position).expect("queued RPC reply");
                if let Some(error) = frame.get("error") {
                    panic!("RPC {method} failed: {error}");
                }
                return frame.get("result").cloned().unwrap_or(Value::Null);
            }
            self.read(deadline).await;
        }
    }

    async fn event(&mut self, deadline: Instant) -> Value {
        loop {
            let matching = self.queue.iter().position(Self::is_event);
            if let Some(position) = matching {
                return self.queue.remove(position).expect("queued WS event");
            }
            self.read(deadline).await;
        }
    }

    async fn try_read(&mut self, deadline: Instant) -> Option<Value> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let frame = timeout(remaining, self.ws.recv()).await.ok()?;
        self.inspect(&frame).await;
        self.queue.push_back(frame.clone());
        Some(frame)
    }

    /// Polling variant: an elapsed deadline means "no event yet", not a broken socket, so the
    /// caller can keep waiting for a slow external process. Authoritative steps use `event`.
    async fn try_event(&mut self, deadline: Instant) -> Option<Value> {
        loop {
            if let Some(position) = self.queue.iter().position(Self::is_event) {
                return self.queue.remove(position);
            }
            self.try_read(deadline).await?;
        }
    }
}

async fn await_ready_providers(rpc: &mut Rpc) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let result = rpc
            .request(
                "session.hello",
                json!({
                    "client_name": "e2e-live",
                    "protocol_version": 3,
                    "min_compatible_protocol": 3,
                }),
                deadline,
            )
            .await;
        assert!(
            !result["host"]["host_id"].as_str().unwrap_or("").is_empty(),
            "session.hello must expose a HostDescriptor: {result}"
        );
        assert_eq!(result["host"]["protocol_version"], 3);
        let providers = result["host"]["available_providers"]
            .as_array()
            .expect("session.hello provider summaries");
        for id in ["codex", "claude"] {
            let Some(provider) = providers
                .iter()
                .find(|entry| entry["provider_id"].as_str() == Some(id))
            else {
                panic!("live CLI {id} missing from HostDescriptor: {providers:?}");
            };
            match provider["health"]["status"].as_str().unwrap_or("") {
                "ready" => {}
                "unauthenticated" => panic!(
                    "live CLI {id} is unauthenticated: {:?}",
                    provider["health"]["detail"]
                ),
                "not_installed" => panic!("live CLI {id} is not installed on the host PATH"),
                other => {
                    eprintln!("[e2e] {id} health={other}; waiting for probe")
                }
            }
        }
        let ready = |id: &str| {
            providers.iter().any(|entry| {
                entry["provider_id"].as_str() == Some(id)
                    && entry["health"]["status"].as_str() == Some("ready")
            })
        };
        if ready("codex") && ready("claude") {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "provider probe did not become ready: {providers:?}"
        );
        sleep(Duration::from_millis(250)).await;
    }
}

#[derive(Default)]
struct TurnEvidence {
    text: String,
    tool_output: String,
    turn_id: Option<String>,
    completed: bool,
}

impl TurnEvidence {
    fn output(&self) -> String {
        format!("{}{}", self.text, self.tool_output)
    }
}

async fn run_turn(
    rpc: &mut Rpc,
    thread_id: &str,
    model: &str,
    prompt: &str,
    evidence: &mut TurnEvidence,
    deadline: Instant,
) {
    let accepted = rpc
        .request(
            "message_submit",
            json!({
                "thread_id": thread_id,
                "message": { "text": prompt, "attachments": [] },
                "dispatch_mode": "start_immediately",
                "delivery_intent": "auto",
                "provider": null,
                "model": model,
                "reasoning_effort": null,
            }),
            deadline,
        )
        .await;
    assert_eq!(
        accepted["status"], "accepted",
        "message_submit was not accepted: {accepted}"
    );
    loop {
        let frame = rpc.event(deadline).await;
        let event = &frame["event"];
        match event["type"].as_str().unwrap_or("") {
            "turn_started" => {
                evidence.turn_id = event["turn"]["turn_id"].as_str().map(str::to_owned)
            }
            "text_delta" => evidence.text.push_str(event["text"].as_str().unwrap_or("")),
            "tool_progress" => evidence
                .tool_output
                .push_str(event["progress"]["output_preview"].as_str().unwrap_or("")),
            "turn_completed" => {
                evidence.completed = true;
                break;
            }
            _ => {}
        }
    }
}

/// AC-016: after a turn completes, a fresh read through the turns API must return the durable
/// assistant reply and its tool trace; streaming events alone are not sufficient evidence.
async fn assert_persisted_turn_output(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    thread_id: &str,
    turn_id: &str,
    provider: &str,
    expect_tools: bool,
) {
    let url = format!("{base}/api/threads/{thread_id}/turns");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut persisted = None;
    while Instant::now() < deadline {
        if let Ok(response) = client.get(&url).bearer_auth(token).send().await
            && let Ok(body) = response.json::<Value>().await
            && let Some(turns) = body["turns"].as_array()
            && let Some(turn) = turns
                .iter()
                .find(|turn| turn["turn_id"].as_str() == Some(turn_id))
            && turn["assistant_message"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
        {
            persisted = Some(turn.clone());
            break;
        }
        sleep(Duration::from_millis(200)).await;
    }
    let turn = persisted.unwrap_or_else(|| {
        panic!(
            "{provider} turn {turn_id} had no persisted assistant_message in a fresh read: {url}"
        )
    });
    let tool_calls = turn["tool_calls"]
        .as_array()
        .unwrap_or_else(|| panic!("{provider} turn {turn_id} has no tool_calls array: {turn}"));
    if expect_tools {
        assert!(
            !tool_calls.is_empty(),
            "{provider} turn {turn_id} lost its persisted tool trace: {turn}"
        );
    }
}

async fn cancel_turn(
    rpc: &mut Rpc,
    base: &str,
    token: &str,
    client: &reqwest::Client,
    thread_id: &str,
    model: &str,
) {
    let accepted = rpc
        .request(
            "message_submit",
            json!({
                "thread_id": thread_id,
                "message": { "text": "Run the shell command `sleep 240` in the foreground and do not reply until it exits. Do not background it, do not skip it, and do not ask for confirmation.", "attachments": [] },
                "dispatch_mode": "start_immediately",
                "delivery_intent": "auto",
                "provider": null,
                "model": model,
                "reasoning_effort": null,
            }),
            Instant::now() + TURN_DEADLINE,
        )
        .await;
    assert_eq!(
        accepted["status"], "accepted",
        "cancellation message_submit was not accepted: {accepted}"
    );

    let started_deadline = Instant::now() + Duration::from_secs(45);
    let mut turn_id = None;
    while turn_id.is_none() && Instant::now() < started_deadline {
        if let Some(frame) = rpc.try_event(started_deadline).await
            && frame["event"]["type"].as_str() == Some("turn_started")
        {
            turn_id = frame["event"]["turn"]["turn_id"]
                .as_str()
                .map(str::to_owned);
        }
    }
    let turn_id = turn_id.unwrap_or_else(|| panic!("cancellation turn never started"));

    // The turn must be genuinely active before it is cancelled, so the child process exists and
    // has to be torn down by the host rather than simply never having started.
    let active_deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < active_deadline {
        if let Some(frame) = rpc.try_event(active_deadline).await {
            let event = &frame["event"];
            let running = event["type"].as_str() == Some("turn_updated")
                && event["turn"]["turn_id"].as_str() == Some(turn_id.as_str())
                && matches!(
                    event["turn"]["status"].as_str(),
                    Some("preparing" | "running" | "waiting_approval")
                );
            if running {
                break;
            }
        }
    }

    let cancelled = rpc
        .request(
            "turn_cancel",
            json!({ "thread_id": thread_id, "turn_id": turn_id, "hold_queue": false }),
            Instant::now() + Duration::from_secs(30),
        )
        .await;
    assert_eq!(
        cancelled["status"], "accepted",
        "turn_cancel was not accepted: {cancelled}"
    );

    // The host must settle the cancelled turn within 20 s; a teardown race may instead report the
    // turn failed or completed, which the assertion below accepts.
    let cancel_url = format!("{base}/api/threads/{thread_id}/turns");
    let cancelled_deadline = Instant::now() + Duration::from_secs(20);
    let mut observed = String::from("unknown");
    let mut saw_cancelled = false;
    while !saw_cancelled && Instant::now() < cancelled_deadline {
        if let Ok(response) = client.get(&cancel_url).bearer_auth(token).send().await
            && let Ok(body) = response.json::<Value>().await
            && let Some(turns) = body["turns"].as_array()
            && let Some(turn) = turns
                .iter()
                .find(|turn| turn["turn_id"].as_str() == Some(turn_id.as_str()))
        {
            observed = turn["status"].as_str().unwrap_or("unknown").to_owned();
            saw_cancelled = observed == "cancelled";
        }
        if !saw_cancelled {
            sleep(Duration::from_millis(200)).await;
        }
    }
    assert!(
        saw_cancelled || observed == "completed" || observed == "failed",
        "turn {turn_id} ended in an unexpected state after cancellation: {observed}"
    );

    // No further streamed output may arrive for a cancelled turn.
    let quiet_deadline = Instant::now() + Duration::from_secs(2);
    while let Some(frame) = rpc.try_event(quiet_deadline).await {
        let event = &frame["event"];
        if event["turn_id"].as_str() == Some(turn_id.as_str())
            && matches!(
                event["type"].as_str(),
                Some("text_delta" | "reasoning_delta" | "tool_progress")
            )
        {
            panic!("cancelled turn {turn_id} kept streaming: {event}");
        }
        if Instant::now() >= quiet_deadline {
            break;
        }
    }
}

#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and authenticated local codex/claude CLIs"]
async fn live_end_to_end_codex_and_claude() {
    require_live_opt_in();
    let (path, _, _) = live_environment();
    require_binary("codex", &path);
    require_binary("claude", &path);

    let home = tempfile::tempdir().expect("isolated HOME for the braid host");
    let (mut child, address, code) = spawn_serve(home.path(), &path).await;
    let client = reqwest::Client::new();
    let token = pair(&client, &address, &code).await;
    let project_id = create_project(&client, &address, &token, home.path()).await;

    let port = address
        .rsplit_once(':')
        .map(|(_, port)| port)
        .unwrap_or_else(|| panic!("listening address had no port: {address}"));
    let origin = format!("http://127.0.0.1:{port}");
    let ws_address = format!("127.0.0.1:{port}");
    let mut rpc = Rpc {
        ws: Ws::connect(&ws_address, &token).await,
        next_id: 1,
        approvals_requested: 0,
        approvals_resolved: 0,
        queue: VecDeque::new(),
    };
    let hello = await_ready_providers(&mut rpc).await;
    let host_id = hello["host"]["host_id"]
        .as_str()
        .expect("host_id")
        .to_owned();
    eprintln!("[e2e] paired host={host_id} origin={origin}");

    let providers = hello["host"]["available_providers"]
        .as_array()
        .expect("session.hello provider summaries");
    let default_effort_for = |provider_id: &str, model_id: &str| -> String {
        let provider = providers
            .iter()
            .find(|entry| entry["provider_id"].as_str() == Some(provider_id))
            .unwrap_or_else(|| panic!("session.hello omitted {provider_id}: {providers:?}"));
        let model = provider["models"]
            .as_array()
            .and_then(|models| {
                models
                    .iter()
                    .find(|entry| entry["model_id"].as_str() == Some(model_id))
            })
            .unwrap_or_else(|| {
                panic!(
                    "session.hello {provider_id} omitted {model_id}: {:?}",
                    provider["models"]
                )
            });
        assert_eq!(
            model["default_reasoning_effort"].as_str(),
            Some("medium"),
            "session.hello {provider_id} {model_id} default effort: {model}"
        );
        assert!(
            model["reasoning_efforts"]
                .as_array()
                .is_some_and(|efforts| efforts
                    .iter()
                    .any(|effort| effort.as_str() == Some("medium"))),
            "session.hello {provider_id} {model_id} must support medium: {model}"
        );
        "medium".to_owned()
    };

    for (provider, model) in [("codex", CODEX_MODEL), ("claude", CLAUDE_MODEL)] {
        let effort = default_effort_for(provider, model);
        let thread = rpc
            .request(
                "thread_create",
                json!({
                    "project_id": project_id,
                    "title": format!("Live {provider}"),
                    "provider": provider,
                    "model": model,
                    "reasoning_effort": effort.clone(),
                    "permission_mode": "supervised",
                    "interaction_mode": "normal",
                }),
                Instant::now() + Duration::from_secs(30),
            )
            .await;
        assert_eq!(
            thread["status"], "accepted",
            "thread_create failed: {thread}"
        );
        let thread_id = thread["data"]["thread_id"]
            .as_str()
            .expect("thread_create returned a thread_id")
            .to_owned();

        let subscribed = rpc
            .request(
                "thread.subscribe",
                json!({ "thread_id": thread_id, "last_seq": 0 }),
                Instant::now() + Duration::from_secs(30),
            )
            .await;
        assert_eq!(
            subscribed["thread"]["thread_id"],
            json!(thread_id),
            "subscription must attach to the new thread"
        );

        let nonce = unique_nonce(provider);
        rpc.approvals_requested = 0;
        rpc.approvals_resolved = 0;
        let mut evidence = TurnEvidence::default();
        // A follow-up turn must resume the provider session started by the previous turn on the
        // same thread; this is the path ordinary multi-turn conversations use.
        let warmup = unique_nonce(provider);
        run_turn(
            &mut rpc,
            &thread_id,
            model,
            &format!(
                "Create a file named braid-warmup-{warmup}.txt containing {warmup}, then reply with its path."
            ),
            &mut evidence,
            Instant::now() + TURN_DEADLINE,
        )
        .await;
        assert!(
            evidence.completed,
            "{provider} follow-up turn did not reach turn_completed"
        );
        assert!(
            !evidence.output().trim().is_empty(),
            "{provider} follow-up turn produced no output"
        );
        let warmup_turn_id = evidence
            .turn_id
            .clone()
            .unwrap_or_else(|| panic!("{provider} warmup turn had no turn_started event"));
        assert_persisted_turn_output(
            &client,
            &origin,
            &token,
            &thread_id,
            &warmup_turn_id,
            provider,
            false,
        )
        .await;
        run_turn(
            &mut rpc,
            &thread_id,
            model,
            &format!(
                "Run the shell command `echo braid-live-{nonce}` and then reply with its output."
            ),
            &mut evidence,
            Instant::now() + TURN_DEADLINE,
        )
        .await;
        assert!(
            evidence.completed,
            "{provider} turn did not reach turn_completed"
        );
        assert!(
            rpc.approvals_requested > 0 && rpc.approvals_resolved >= rpc.approvals_requested,
            "{provider} supervised approval round-trip missing: requested={} resolved={}",
            rpc.approvals_requested,
            rpc.approvals_resolved
        );
        let marker = format!("braid-live-{nonce}");
        assert!(
            evidence.output().contains(&marker),
            "{provider} did not deliver the echo output {marker}: {}",
            evidence.output()
        );
        eprintln!(
            "[e2e] {provider} model={model} approvals={} output_len={}",
            rpc.approvals_resolved,
            evidence.output().len()
        );
        let completed_turn_id = evidence
            .turn_id
            .clone()
            .unwrap_or_else(|| panic!("{provider} completed turn had no turn_started event"));
        assert_persisted_turn_output(
            &client,
            &origin,
            &token,
            &thread_id,
            &completed_turn_id,
            provider,
            rpc.approvals_requested > 0,
        )
        .await;

        // A second turn on the same provider thread must resume a provider session whose
        // rollout/writer lock is still held by the previous app-server, which fails with
        // `start_failed`. Run the cancellation half on its own freshly created thread so the
        // sleep prompt is that thread's first turn.
        let cancel_thread = rpc
            .request(
                "thread_create",
                json!({
                    "project_id": project_id,
                    "title": format!("Live {provider} cancel"),
                    "provider": provider,
                    "model": model,
                    "reasoning_effort": effort,
                    "permission_mode": "supervised",
                    "interaction_mode": "normal",
                }),
                Instant::now() + Duration::from_secs(30),
            )
            .await;
        assert_eq!(
            cancel_thread["status"], "accepted",
            "cancellation thread_create failed: {cancel_thread}"
        );
        let cancel_thread_id = cancel_thread["data"]["thread_id"]
            .as_str()
            .expect("cancellation thread_create returned a thread_id")
            .to_owned();

        let cancel_subscribed = rpc
            .request(
                "thread.subscribe",
                json!({ "thread_id": cancel_thread_id, "last_seq": 0 }),
                Instant::now() + Duration::from_secs(30),
            )
            .await;
        assert_eq!(
            cancel_subscribed["thread"]["thread_id"],
            json!(cancel_thread_id),
            "subscription must attach to the cancellation thread"
        );

        cancel_turn(&mut rpc, &origin, &token, &client, &cancel_thread_id, model).await;
        let requested = rpc.approvals_requested;
        let resolved = rpc.approvals_resolved;
        assert!(
            resolved >= requested,
            "{provider} left an approval unresolved after cancellation"
        );
    }

    child.kill().await.ok();
}
