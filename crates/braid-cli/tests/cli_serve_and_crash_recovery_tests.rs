//! Behavior tests for the headless `braid` host: cross-process pairing and auth,
//! fail-closed binding, secret redaction, and real-process crash reconciliation.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{ApprovalStatus, ThreadStatus, TurnStatus};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::time::timeout;

/// The CLI binary under test, supplied by Cargo for the `braid` bin target.
fn braid() -> Command {
    Command::new(env!("CARGO_BIN_EXE_braid"))
}

/// The PATH a spawned host resolves its providers on.
///
/// `braid serve` runs provider discovery at startup and the OpenCode adapter starts a real
/// `opencode serve` child for it. The crash-recovery tests SIGKILL the host, so no `Drop` runs and
/// that child would outlive the test. Pointing the host at the system directories keeps the
/// developer's installed agent CLIs out of reach, so discovery finds nothing to spawn.
fn isolated_path() -> Option<String> {
    #[cfg(unix)]
    {
        Some("/usr/bin:/bin:/usr/sbin:/sbin".to_owned())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Extract the actual listening address from the startup banner. A `:0` bind
/// is replaced by the OS-chosen port in this line, so callers always dial the
/// live listener rather than the requested wildcard port.
fn parse_listening(line: &str) -> Option<String> {
    let rest = line.strip_prefix("braid listening on http://")?.trim();
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

/// Extract a pairing code from a `pairing code: <code>` line.
fn parse_code(line: &str) -> Option<String> {
    let rest = line.strip_prefix("pairing code: ")?.trim();
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

/// Send a POSIX signal to a process. Used to simulate an abrupt host crash.
fn kill(pid: u32, sig: i32) {
    #[cfg(unix)]
    {
        let result = unsafe { libc::kill(pid as libc::pid_t, sig) };
        assert_eq!(result, 0, "libc::kill must reach the host process");
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, sig);
    }
}

/// Spawn `braid serve` with an isolated `HOME`, draining stderr so the child
/// never blocks on a full pipe. Stdout lines are forwarded over a channel so
/// the startup banner can be consumed while the pipe stays open.
async fn spawn_serve_env(
    home: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> (Child, String, String) {
    let mut command = braid();
    command
        .env("HOME", home)
        .arg("serve")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path) = isolated_path() {
        command.env("PATH", path);
    }
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn braid serve");

    let stderr = child.stderr.take().expect("stderr pipe");
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            line.clear();
        }
    });

    let stdout = child.stdout.take().expect("stdout pipe");
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            if sender.send(line.trim_end().to_string()).is_err() {
                break;
            }
            line.clear();
        }
    });

    let wants_pair = args.contains(&"--pair");
    let mut address = String::new();
    let mut code = String::new();
    loop {
        let line = timeout(Duration::from_secs(30), receiver.recv())
            .await
            .expect("braid serve did not print a startup banner")
            .expect("stdout closed before the startup banner");
        if let Some(found) = parse_listening(&line) {
            address = found;
        }
        if let Some(found) = parse_code(&line) {
            code = found;
        }
        if !address.is_empty() && (!wants_pair || !code.is_empty()) {
            return (child, address, code);
        }
    }
}

async fn spawn_serve(home: &Path, args: &[&str]) -> (Child, String, String) {
    spawn_serve_env(home, args, &[]).await
}

/// Redeem a pairing code against a live host and return the minted token.
async fn redeem(client: &reqwest::Client, address: &str, code: &str) -> String {
    let response = client
        .post(format!("http://{address}/api/auth/pair"))
        .json(&json!({ "pairing_code": code }))
        .send()
        .await
        .expect("pairing request");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a fresh pairing code must be redeemed once"
    );
    let body: Value = response.json().await.expect("pairing response body");
    body.get("token")
        .or_else(|| body.get("access_token"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .expect("pairing response carries a bearer token")
}

#[tokio::test]
async fn serve_and_pair_across_processes() {
    let home = tempfile::tempdir().expect("temp HOME");
    let (mut child, address, code) =
        spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
    assert!(!code.is_empty(), "--pair must print a pairing code");

    let client = reqwest::Client::new();
    let token = redeem(&client, &address, &code).await;

    let reused = client
        .post(format!("http://{address}/api/auth/pair"))
        .json(&json!({ "pairing_code": code }))
        .send()
        .await
        .expect("pairing code reuse request");
    assert_eq!(
        reused.status(),
        StatusCode::UNAUTHORIZED,
        "a redeemed pairing code must be single-use across processes"
    );

    let projects = client
        .get(format!("http://{address}/api/projects"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("authenticated project read")
        .status();
    assert_eq!(projects, StatusCode::OK, "minted token must authenticate");

    child.kill().await.ok();
}

#[tokio::test]
async fn auth_list_and_revoke_blocks_running_server() {
    let home = tempfile::tempdir().expect("temp HOME");
    let (mut child, address, code) =
        spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
    let client = reqwest::Client::new();
    let token = redeem(&client, &address, &code).await;

    let listed = braid()
        .env("HOME", home.path())
        .args(["auth", "list"])
        .output()
        .await
        .expect("braid auth list");
    assert!(listed.status.success(), "auth list must exit successfully");
    let listing = String::from_utf8_lossy(&listed.stdout);
    let row = listing
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get("token_id").is_some())
        .expect("auth list prints one JSON object per device");
    assert!(row.get("device_name").is_some());
    assert!(row.get("created_at").is_some());
    assert!(row.get("revoked_at").is_some());
    let token_id = row["token_id"]
        .as_str()
        .expect("string token_id")
        .to_string();

    let revoked = braid()
        .env("HOME", home.path())
        .args(["auth", "revoke", &token_id])
        .output()
        .await
        .expect("braid auth revoke");
    assert!(
        revoked.status.success(),
        "auth revoke must exit successfully"
    );
    assert!(
        String::from_utf8_lossy(&revoked.stdout).contains(&format!("revoked {token_id}")),
        "auth revoke confirms the revoked token id"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut rejected = false;
    while Instant::now() < deadline {
        let status = client
            .get(format!("http://{address}/api/projects"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("request with revoked token")
            .status();
        if status == StatusCode::UNAUTHORIZED {
            rejected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        rejected,
        "a revoked token must be rejected by the already-running host within 2s"
    );

    child.kill().await.ok();
}

#[tokio::test]
async fn env_token_and_private_secret_file() {
    let home = tempfile::tempdir().expect("temp HOME");
    let token = "0123456789abcdef".repeat(4);
    assert_eq!(token.len(), 64);

    let (mut child, address, _) = spawn_serve_env(
        home.path(),
        &["--bind", "127.0.0.1:0"],
        &[("BRAID_AUTH_TOKEN", &token)],
    )
    .await;

    let client = reqwest::Client::new();
    let status = client
        .get(format!("http://{address}/api/projects"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("Bearer BRAID_AUTH_TOKEN request")
        .status();
    assert_eq!(
        status,
        StatusCode::OK,
        "BRAID_AUTH_TOKEN must work as Bearer"
    );

    let secret = home.path().join(".braid").join("secret");
    if secret.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&secret)
                .expect("secret metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "the local secret file must be private on Unix");
        }
    }

    child.kill().await.ok();
}

#[tokio::test]
async fn logs_redact_tokens() {
    let home = tempfile::tempdir().expect("temp HOME");
    let nonce = "deadbeef".repeat(8);

    let mut command = braid();
    if let Some(path) = isolated_path() {
        command.env("PATH", path);
    }
    command
        .env("HOME", home.path())
        .env("BRAID_AUTH_TOKEN", &nonce)
        .arg("serve")
        .args(["--bind", "127.0.0.1:0", "--pair"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().expect("spawn braid serve");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
    let stderr = child.stderr.take().expect("stderr pipe");

    // Consume the intentional operator banner (listening line and pairing code)
    // before capturing the tracing log stream, which must not echo secrets.
    let mut code = String::new();
    let mut listening = false;
    loop {
        let mut line = String::new();
        let read = timeout(Duration::from_secs(30), stdout.read_line(&mut line))
            .await
            .expect("startup banner timed out")
            .expect("stdout read");
        assert!(read > 0, "serve exited before printing its banner");
        assert!(
            !line.contains(&nonce),
            "the raw auth token must never appear in stdout"
        );
        if let Some(found) = parse_code(line.trim_end()) {
            code = found;
        }
        if parse_listening(line.trim_end()).is_some() {
            listening = true;
        }
        if listening && !code.is_empty() {
            break;
        }
    }
    assert!(!code.is_empty());

    let captured = Arc::new(Mutex::new(String::new()));
    let stdout_sink = Arc::clone(&captured);
    let stdout_task = tokio::spawn(async move {
        let mut reader = stdout;
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            stdout_sink.lock().expect("log buffer").push_str(&line);
            line.clear();
        }
    });
    let stderr_sink = Arc::clone(&captured);
    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            stderr_sink.lock().expect("log buffer").push_str(&line);
            line.clear();
        }
    });

    tokio::time::sleep(Duration::from_secs(2)).await;
    child.kill().await.ok();
    stdout_task.abort();
    stderr_task.abort();
    let logs = captured.lock().expect("log buffer").clone();
    assert!(
        !logs.contains(&nonce),
        "raw auth token must be redacted from logs"
    );
    assert!(
        !logs.contains(&code),
        "pairing code must be redacted from logs"
    );
}

#[tokio::test]
async fn non_loopback_bind_fails_closed() {
    let home = tempfile::tempdir().expect("temp HOME");
    let result = timeout(
        Duration::from_secs(30),
        braid()
            .env("HOME", home.path())
            .args(["serve", "--bind", "0.0.0.0:0"])
            .output(),
    )
    .await
    .expect("non-loopback bind must fail within 30s")
    .expect("spawn braid serve");
    assert!(
        !result.status.success(),
        "unauthenticated non-loopback bind must exit non-zero"
    );
    let stderr = String::from_utf8_lossy(&result.stderr).to_ascii_lowercase();
    assert!(
        stderr.contains("auth") || stderr.contains("pair") || stderr.contains("token"),
        "the failure must explain that credentials or pairing are required: {stderr}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn sigkill_restart_reconciles_unfinished_turns() {
    let home = tempfile::tempdir().expect("temp HOME");
    let config = StorageConfig {
        data_dir: home.path().join(".braid"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;

    // Seed the exact states Alternate scenario C describes, bypassing the
    // orchestrator so the reconciliation code is the only thing under test.
    let seed = Storage::open(config.clone()).await.expect("seed storage");
    let project = seed
        .create_project("crash-seed", "/tmp/crash-seed", "main")
        .await
        .expect("create project");
    let workspace_id = seed
        .list_workspaces(&project.project_id)
        .await
        .expect("list workspaces")[0]
        .workspace_id
        .clone();
    let thread_id = "thread-crash-recovery";
    seed.execute_write(&format!(
        "INSERT INTO proj_threads (thread_id, project_id, workspace_id, title, status, provider, \
         provider_session_id, model, reasoning_effort, permission_mode, interaction_mode, \
         queue_held, last_event_seq, updated_at) VALUES ('{thread_id}', '{pid}', '{wid}', \
         'crash seed', 'working', 'codex', NULL, 'seed-model', NULL, 'supervised', 'normal', \
         0, 0, {now})",
        pid = project.project_id,
        wid = workspace_id,
    ))
    .await
    .expect("insert thread");

    let message = json!({ "text": "seed", "attachments": [] }).to_string();
    for (ordinal, status) in ["preparing", "running", "waiting_approval"]
        .iter()
        .enumerate()
    {
        let turn_id = format!("turn-active-{ordinal}");
        seed.execute_write(&format!(
            "INSERT INTO proj_turns (turn_id, thread_id, ordinal, status, queue_position, \
             steer_when_ready_turn_id, provider, model, reasoning_effort, user_message_json, \
             checkpoint_id, usage_json, error_code, created_at, started_at, finished_at) \
             VALUES ('{turn_id}', '{thread_id}', {ordinal}, '{status}', NULL, NULL, 'codex', \
             'seed-model', NULL, '{message}', NULL, NULL, NULL, {now}, NULL, NULL)"
        ))
        .await
        .expect("insert active turn");
    }
    seed.execute_write(&format!(
        "INSERT INTO proj_turns (turn_id, thread_id, ordinal, status, queue_position, \
         steer_when_ready_turn_id, provider, model, reasoning_effort, user_message_json, \
         checkpoint_id, usage_json, error_code, created_at, started_at, finished_at) \
         VALUES ('turn-queued', '{thread_id}', 3, 'queued', 1, NULL, 'codex', 'seed-model', \
         NULL, '{message}', NULL, NULL, NULL, {now}, NULL, NULL)"
    ))
    .await
    .expect("insert queued turn");
    seed.execute_write(&format!(
        "INSERT INTO proj_approvals (approval_id, thread_id, turn_id, kind, status, \
         request_json, decision_json, resolved_by_client, created_at, resolved_at) \
         VALUES ('approval-pending', '{thread_id}', 'turn-active-2', 'tool_approval', \
         'pending', '{{\"tool_name\":\"bash\",\"command\":\"echo hi\",\"payload\":{{}}}}', \
         NULL, NULL, {now}, NULL)"
    ))
    .await
    .expect("insert pending approval");
    drop(seed);

    let (mut first, _, _) = spawn_serve(home.path(), &["--bind", "127.0.0.1:0"]).await;
    kill(first.id().expect("first host pid"), libc::SIGKILL);
    first.wait().await.expect("await killed host");

    // The second host reconciles and resumes before it prints its listening banner.
    let (mut second, _, _) = spawn_serve(home.path(), &["--bind", "127.0.0.1:0"]).await;
    second.kill().await.ok();

    let reopened = Storage::open(config).await.expect("reopen storage");
    // Resume runs after reconciliation and before the banner, so the newest interrupted turn is
    // already reset. Its background dispatch may have failed once the host was killed, so only the
    // fact that it is no longer interrupted is stable.
    for ordinal in 0..2 {
        let turn = reopened
            .get_turn(&format!("turn-active-{ordinal}"))
            .await
            .expect("read older turn")
            .expect("older interrupted turn survives restart");
        assert_eq!(
            turn.status,
            TurnStatus::Interrupted,
            "an interrupted turn a later turn superseded must stay interrupted"
        );
    }
    let newest = reopened
        .get_turn("turn-active-2")
        .await
        .expect("read newest turn")
        .expect("newest interrupted turn survives restart");
    assert_ne!(
        newest.status,
        TurnStatus::Interrupted,
        "the newest interrupted turn must be resumed by the second host"
    );
    let queued = reopened
        .get_turn("turn-queued")
        .await
        .expect("read queued turn")
        .expect("queued turn survives restart");
    assert_eq!(
        queued.status,
        TurnStatus::Queued,
        "queued turns stay untouched"
    );
    let approval = reopened
        .get_approval("approval-pending")
        .await
        .expect("read approval")
        .expect("approval survives restart");
    assert_eq!(approval.status, ApprovalStatus::Cancelled);
    let thread = reopened
        .get_thread(thread_id)
        .await
        .expect("read thread")
        .expect("thread survives restart");
    assert_ne!(
        thread.status,
        ThreadStatus::Interrupted,
        "a thread with a resumed turn must leave the interrupted state"
    );
    assert!(thread.queue_held, "recovery must hold the queue");
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    std::process::Command::new("ps")
        .arg("-p")
        .arg(pid.to_string())
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
async fn ws_connect(address: &str, token: &str) -> TcpStream {
    ws_connect_path(address, token, "/ws/rpc").await
}

#[cfg(unix)]
async fn ws_connect_path(address: &str, token: &str, path: &str) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.expect("ws connect");
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: braid.v1, auth.{token}\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("ws handshake write");
    let mut bytes = Vec::new();
    let mut one = [0u8; 1];
    loop {
        stream
            .read_exact(&mut one)
            .await
            .expect("ws handshake read");
        bytes.push(one[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let banner = String::from_utf8_lossy(&bytes);
    assert!(
        banner.starts_with("HTTP/1.1 101"),
        "ws upgrade failed: {banner}"
    );
    assert!(
        banner.to_ascii_lowercase().contains("braid.v1"),
        "server must echo braid.v1"
    );
    stream
}

#[cfg(unix)]
async fn ws_send(stream: &mut TcpStream, value: &Value) {
    let payload = serde_json::to_vec(value).expect("rpc encode");
    ws_send_opcode(stream, 0x1, &payload).await;
}

#[cfg(unix)]
async fn ws_send_opcode(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x80 | opcode);
    match payload.len() {
        0..=125 => frame.push(0x80 | payload.len() as u8),
        126..=65535 => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        _ => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&[0u8; 4]);
    frame.extend_from_slice(payload);
    stream.write_all(&frame).await.expect("ws frame write");
}

#[cfg(unix)]
async fn ws_read(stream: &mut TcpStream) -> Value {
    loop {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).await.expect("ws frame header");
        let opcode = head[0] & 0x0f;
        let masked = head[1] & 0x80 != 0;
        let mut len = (head[1] & 0x7f) as u64;
        if len == 126 {
            let mut ext = [0u8; 2];
            stream
                .read_exact(&mut ext)
                .await
                .expect("ws extended length");
            len = u16::from_be_bytes(ext) as u64;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            stream
                .read_exact(&mut ext)
                .await
                .expect("ws extended length");
            len = u64::from_be_bytes(ext);
        }
        let mask = if masked {
            let mut bytes = [0u8; 4];
            stream.read_exact(&mut bytes).await.expect("ws mask");
            bytes
        } else {
            [0u8; 4]
        };
        let mut payload = vec![0u8; len as usize];
        stream.read_exact(&mut payload).await.expect("ws payload");
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        if opcode != 0x1 {
            continue;
        }
        return serde_json::from_slice(&payload).expect("ws json frame");
    }
}

#[cfg(unix)]
async fn ws_call(stream: &mut TcpStream, id: u64, method: &str, params: Value) -> Value {
    ws_send(
        stream,
        &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
    )
    .await;
    loop {
        let frame = timeout(Duration::from_secs(10), ws_read(stream))
            .await
            .expect("rpc response timeout");
        if frame.get("id").and_then(Value::as_u64) == Some(id) {
            assert!(frame.get("error").is_none(), "rpc error: {frame}");
            return frame.get("result").cloned().unwrap_or(Value::Null);
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_terminates_active_turn_children() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("temp HOME");
    let bin = tempfile::tempdir().expect("temp bin");
    let wrapper_pid_file = bin.path().join("wrapper.pid");
    let child_pid_file = bin.path().join("child.pid");
    let script = r#"#!/bin/sh
case "$1" in
  --version) echo 'codex 1.0.0-test'; exit 0 ;;
  login) echo '{"loggedIn":true}'; exit 0 ;;
  app-server)
    echo $$ > "$BRAID_TEST_WRAPPER_PID"
    /bin/sh -c 'exec sleep 300' &
    echo $! > "$BRAID_TEST_CHILD_PID"
    # Keep the request loop in the foreground: POSIX shells redirect an async command's stdin
    # from /dev/null in non-interactive scripts, so a background reader never sees the protocol.
    while IFS= read -r line; do
      case "$line" in
        *'"method":"initialize"'*) echo '{"jsonrpc":"2.0","id":1,"result":{}}' ;;
        *'"method":"thread/start"'*) echo '{"jsonrpc":"2.0","id":2,"result":{"thread":{"id":"test-thread","sessionId":"test-session"}}}' ;;
      esac
    done
    ;;
esac
"#;
    let wrapper = bin.path().join("codex");
    std::fs::write(&wrapper, script).expect("write codex wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("make codex wrapper executable");

    let path = format!("{}:/usr/bin:/bin", bin.path().display());
    let (mut child, address, code) = spawn_serve_env(
        home.path(),
        &["--bind", "127.0.0.1:0", "--pair"],
        &[
            ("PATH", path.as_str()),
            (
                "BRAID_TEST_WRAPPER_PID",
                wrapper_pid_file.to_str().expect("wrapper pid path"),
            ),
            (
                "BRAID_TEST_CHILD_PID",
                child_pid_file.to_str().expect("child pid path"),
            ),
        ],
    )
    .await;
    let server_pid = child.id().expect("server pid");
    let client = reqwest::Client::new();
    let token = redeem(&client, &address, &code).await;

    let project = client
        .post(format!("http://{address}/api/projects"))
        .bearer_auth(&token)
        .json(&json!({
            "name": "sigterm",
            "root_path": home.path().to_string_lossy(),
            "default_branch": "main",
        }))
        .send()
        .await
        .expect("create project")
        .json::<Value>()
        .await
        .expect("project response");
    let project_id = project["project_id"]
        .as_str()
        .expect("project id")
        .to_owned();

    let mut ws = ws_connect(&address, &token).await;
    let thread = ws_call(
        &mut ws,
        1,
        "thread.create",
        json!({
            "project_id": project_id,
            "title": "SIGTERM cleanup",
            "provider": "codex",
            "model": "gpt-5-codex",
            "reasoning_effort": null,
            "permission_mode": "supervised",
            "interaction_mode": "normal",
        }),
    )
    .await;
    let thread_id = thread["data"]["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let submitted = ws_call(
        &mut ws,
        2,
        "message.submit",
        json!({
            "thread_id": thread_id,
            "message": { "text": "stay alive", "attachments": [] },
            "dispatch_mode": "start_immediately",
            "delivery_intent": "auto",
            "provider": null,
            "model": null,
            "reasoning_effort": null,
        }),
    )
    .await;
    assert_eq!(
        submitted["status"], "accepted",
        "turn submission must be accepted"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut active = false;
    while Instant::now() < deadline {
        let turns: Value = client
            .get(format!("http://{address}/api/threads/{thread_id}/turns"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("read turns")
            .json()
            .await
            .expect("turns response");
        if turns["turns"].as_array().is_some_and(|list| {
            list.iter().any(|turn| {
                matches!(
                    turn["status"].as_str().unwrap_or_default(),
                    "preparing" | "running"
                )
            })
        }) {
            active = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(active, "turn must be active before SIGTERM");

    // Model-catalog discovery can start and close an app-server before the
    // turn begins, leaving a dead pid in the shared file, so only read it
    // once the turn is active and its own app-server has recorded a live pid.
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let live_pid = std::fs::read_to_string(&child_pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok())
            .is_some_and(process_alive);
        if live_pid {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let turns_diag: Value = client
        .get(format!("http://{address}/api/threads/{thread_id}/turns"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("read turns")
        .json()
        .await
        .expect("turns response");
    assert!(
        child_pid_file.exists(),
        "codex wrapper must record its child pid; turns: {turns_diag}"
    );
    let child_pid: u32 = std::fs::read_to_string(&child_pid_file)
        .expect("codex wrapper must record its child pid")
        .trim()
        .parse()
        .expect("numeric child pid");
    assert!(
        process_alive(child_pid),
        "codex child must be alive before SIGTERM"
    );

    kill(server_pid, libc::SIGTERM);
    let reaper = tokio::spawn(async move { child.wait().await });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !process_alive(server_pid) && !process_alive(child_pid) {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = timeout(Duration::from_secs(2), reaper).await;
    assert!(!process_alive(server_pid), "server must exit after SIGTERM");
    assert!(
        !process_alive(child_pid),
        "codex child must be terminated with the host"
    );
}

/// Write an optional host config inside an isolated HOME.
fn write_config(home: &Path, contents: &str) {
    let dir = home.join(".braid");
    std::fs::create_dir_all(&dir).expect("create isolated .braid");
    std::fs::write(dir.join("config.toml"), contents).expect("write isolated config.toml");
}

/// A wildcard bind prints `0.0.0.0:<port>`; dial it through loopback.
fn dial_address(address: &str) -> String {
    match address.strip_prefix("0.0.0.0:") {
        Some(port) => format!("127.0.0.1:{port}"),
        None => address.to_owned(),
    }
}

/// Perform a raw WS upgrade with an explicit Origin, returning the stream and response banner.
#[cfg(unix)]
async fn ws_handshake(address: &str, token: &str, origin: &str) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(address).await.expect("ws connect");
    let request = format!(
        "GET /ws/rpc HTTP/1.1\r\nHost: {address}\r\nOrigin: {origin}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: braid.v1, auth.{token}\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("ws handshake write");
    let mut bytes = Vec::new();
    let mut one = [0u8; 1];
    loop {
        stream
            .read_exact(&mut one)
            .await
            .expect("ws handshake read");
        bytes.push(one[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    (stream, String::from_utf8_lossy(&bytes).into_owned())
}

/// AC-011: `~/.braid/config.toml` reaches the host descriptor and the origin allow-list.
#[cfg(unix)]
#[tokio::test]
async fn config_toml_applies_display_name_and_allowed_origins() {
    let home = tempfile::tempdir().expect("temp HOME");
    let configured_origin = "http://config.example:5173";
    write_config(
        home.path(),
        &format!(
            "display_name = \"Configured Lab Host\"\n\
             allowed_origins = [\"{configured_origin}\"]\n\
             outbox_poll_interval_ms = 20\n\
             maintenance_interval_secs = 1\n\
             watchdog_streaming_timeout_secs = 2\n\
             watchdog_reasoning_timeout_secs = 3\n\
             watchdog_tool_timeout_secs = 4\n\
             idle_process_reap_secs = 5\n"
        ),
    );
    let (mut child, address, code) =
        spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
    let client = reqwest::Client::new();
    let token = redeem(&client, &address, &code).await;

    let health = client
        .get(format!("http://{address}/api/health"))
        .send()
        .await
        .expect("health request")
        .status();
    assert_eq!(
        health,
        StatusCode::OK,
        "a configured host must serve health"
    );

    let (_stream, banner) = ws_handshake(&address, &token, configured_origin).await;
    assert!(
        banner.starts_with("HTTP/1.1 101"),
        "a configured origin must be accepted: {banner}"
    );
    let mut ws = ws_connect(&address, &token).await;
    let hello = ws_call(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "config-test",
            "protocol_version": 3,
            "min_compatible_protocol": 3,
        }),
    )
    .await;
    assert_eq!(
        hello["host"]["display_name"],
        json!("Configured Lab Host"),
        "config.toml display_name must reach session.hello: {hello}"
    );

    let (_rejected, banner) = ws_handshake(&address, &token, "https://evil.example").await;
    assert!(
        banner.starts_with("HTTP/1.1 403"),
        "an origin outside the configured list must be refused: {banner}"
    );
    child.kill().await.ok();
}

/// AC-011: with no config file, the documented defaults apply and no extra origin is allowed.
#[cfg(unix)]
#[tokio::test]
async fn absent_config_toml_uses_documented_defaults() {
    let home = tempfile::tempdir().expect("temp HOME");
    let (mut child, address, code) =
        spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
    let client = reqwest::Client::new();
    let token = redeem(&client, &address, &code).await;

    let mut ws = ws_connect(&address, &token).await;
    let hello = ws_call(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "defaults-test",
            "protocol_version": 3,
            "min_compatible_protocol": 3,
        }),
    )
    .await;
    let display = hello["host"]["display_name"]
        .as_str()
        .expect("a default display name")
        .to_owned();
    assert!(
        !display.is_empty(),
        "the default display name must not be empty"
    );
    assert_ne!(display, "Configured Lab Host");

    let (_rejected, banner) = ws_handshake(&address, &token, "https://evil.example").await;
    assert!(
        banner.starts_with("HTTP/1.1 403"),
        "default allowed_origins is empty: {banner}"
    );
    child.kill().await.ok();
}

/// AC-011: malformed TOML, a wrong value type and a zero interval all fail before binding.
#[tokio::test]
async fn invalid_config_toml_fails_closed_before_binding() {
    for (label, contents, key) in [
        ("malformed", "display_name = [unterminated\n", "config"),
        ("wrong type", "display_name = 42\n", "display_name"),
        (
            "zero interval",
            "outbox_poll_interval_ms = 0\n",
            "outbox_poll_interval_ms",
        ),
    ] {
        let home = tempfile::tempdir().expect("temp HOME");
        write_config(home.path(), contents);
        let result = timeout(
            Duration::from_secs(30),
            braid()
                .env("HOME", home.path())
                .args(["serve", "--bind", "127.0.0.1:0"])
                .output(),
        )
        .await
        .expect("invalid config must fail promptly")
        .expect("spawn braid serve");
        assert!(
            !result.status.success(),
            "{label}: startup must exit non-zero"
        );
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            !stdout.contains("braid listening on http://"),
            "{label}: no listener may be printed: {stdout}"
        );
        let stderr = String::from_utf8_lossy(&result.stderr).to_ascii_lowercase();
        assert!(
            stderr.contains(key),
            "{label}: the error must name `{key}`: {stderr}"
        );
    }
}

/// AC-011: a host paired once on a wildcard address restarts there without `--pair`.
#[cfg(unix)]
#[tokio::test]
async fn paired_non_loopback_host_restarts_without_pair_flag() {
    let home = tempfile::tempdir().expect("temp HOME");
    let (mut first, address, code) =
        spawn_serve(home.path(), &["--bind", "0.0.0.0:0", "--pair"]).await;
    let client = reqwest::Client::new();
    let token = redeem(&client, &dial_address(&address), &code).await;
    first.kill().await.ok();

    let (mut second, restarted, _) = spawn_serve(home.path(), &["--bind", "0.0.0.0:0"]).await;
    let status = client
        .get(format!("http://{}/api/projects", dial_address(&restarted)))
        .bearer_auth(&token)
        .send()
        .await
        .expect("paired restart request")
        .status();
    assert_eq!(
        status,
        StatusCode::OK,
        "a persisted device token must authorize the restarted non-loopback host"
    );
    second.kill().await.ok();
}

/// AC-011: a non-loopback host whose only token is revoked must fail closed.
#[tokio::test]
async fn revoked_only_token_non_loopback_start_fails_closed() {
    let home = tempfile::tempdir().expect("temp HOME");
    let (mut child, address, code) =
        spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
    let client = reqwest::Client::new();
    let _ = redeem(&client, &address, &code).await;

    let listed = braid()
        .env("HOME", home.path())
        .args(["auth", "list"])
        .output()
        .await
        .expect("auth list");
    assert!(listed.status.success(), "auth list must succeed");
    let row = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value.get("token_id").is_some())
        .expect("a paired device is listed");
    let token_id = row["token_id"].as_str().expect("token id").to_owned();
    let revoked = braid()
        .env("HOME", home.path())
        .args(["auth", "revoke", &token_id])
        .output()
        .await
        .expect("auth revoke");
    assert!(revoked.status.success());
    child.kill().await.ok();

    let result = timeout(
        Duration::from_secs(10),
        braid()
            .env("HOME", home.path())
            .args(["serve", "--bind", "0.0.0.0:0"])
            .output(),
    )
    .await
    .expect("revoked-credential start must fail promptly")
    .expect("spawn braid serve");
    assert!(
        !result.status.success(),
        "an all-revoked host must not bind non-loopback"
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        !stdout.contains("braid listening on http://"),
        "no listener may be printed: {stdout}"
    );
    let stderr = String::from_utf8_lossy(&result.stderr).to_ascii_lowercase();
    assert!(
        stderr.contains("auth") || stderr.contains("pair") || stderr.contains("token"),
        "the failure must explain the missing credential: {stderr}"
    );
}

/// AC-003/AC-011: a short configured outbox interval runs a session hook in the background.
#[tokio::test]
async fn short_outbox_interval_runs_session_hook_without_manual_pass() {
    let home = tempfile::tempdir().expect("temp HOME");
    write_config(
        home.path(),
        "outbox_poll_interval_ms = 20\nmaintenance_interval_secs = 1\n",
    );
    let data_dir = home.path().join(".braid");
    let marker = data_dir.join("hook-ran.marker");
    std::fs::write(
        data_dir.join("hooks.toml"),
        format!(
            "[[hooks]]\nid = \"interval-marker\"\nevent = \"turn.ended\"\n\
             command = \"/bin/sh\"\nargs = [\"-c\", \"printf ran > {}\"]\ncwd = \"host\"\n\
             timeout_secs = 5\n",
            marker.display()
        ),
    )
    .expect("write hooks.toml");

    let config = StorageConfig {
        data_dir: data_dir.clone(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    let seed = Storage::open(config).await.expect("seed storage");
    let payload = json!({
        "hook_id": "interval-marker",
        "event": {
            "hook_version": "braid.hook.v1",
            "event": "turn.ended",
            "event_id": "seed:1",
            "occurred_at": now,
            "data": {},
        },
    });
    seed.execute_write(&format!(
        "INSERT INTO outbox_effects (effect_id, effect_type, dedupe_key, payload_json, status, \
         locked_until, retry_count, max_retries, created_at, updated_at) VALUES \
         ('effect-hook', 'run_hook', NULL, '{}', 'pending', NULL, 0, 5, {now}, {now})",
        payload.to_string().replace('\'', "''")
    ))
    .await
    .expect("insert pending hook effect");
    drop(seed);

    let (mut child, _, _) = spawn_serve(home.path(), &["--bind", "127.0.0.1:0"]).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ran = false;
    while Instant::now() < deadline {
        // The shell creates the marker before its write lands; accept only the complete output.
        if std::fs::read_to_string(&marker).is_ok_and(|contents| contents == "ran") {
            ran = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        ran,
        "the background hook worker must run the effect without a manual outbox pass"
    );
    assert_eq!(
        std::fs::read_to_string(&marker).expect("hook marker"),
        "ran",
        "the configured hook command must have written the marker file"
    );
    child.kill().await.ok();
}

/// AC-011: rotating logs under `~/.braid/logs` redact credentials but preserve UUID correlation ids.
///
/// Requires the binary probe helper `BRAID_LOG_PROBE`: after logging is initialized, its value is
/// emitted verbatim through `logging::redact` on one tracing line.
#[tokio::test]
async fn rotating_logs_redact_credentials_and_keep_uuid() {
    let home = tempfile::tempdir().expect("temp HOME");
    let hex_token = "0123456789abcdef".repeat(4);
    let base64url = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU2Nzg5";
    let authorization = "AuthSecretValue_9xY8zW7vU6tS5rQ4pO3nM2lK1jH0gF";
    let cookie = "CookieSecretValue_5aB4cD3eF2gH1iJ0kL9mN8oP7q";
    let subprotocol = "ProtocolSecretValue_1z2y3x4w5v6u7t8s9r0q";
    let server_password = "SENSITIVE_PASSWORD";
    let basic_secret = "SENSITIVE_BASIC";
    let correlation_id = "550e8400-e29b-41d4-a716-446655440000";
    let payload = format!(
        "probe token={hex_token} b64={base64url} Authorization: Bearer {authorization} \
         Cookie: braid_session={cookie} Sec-WebSocket-Protocol: braid.v1, auth.{subprotocol} \
         server password {server_password} Basic {basic_secret} \
         correlation_id={correlation_id}"
    );

    let (mut child, _, _) = spawn_serve_env(
        home.path(),
        &["--bind", "127.0.0.1:0"],
        &[("BRAID_LOG_PROBE", payload.as_str())],
    )
    .await;
    kill(child.id().expect("host pid"), libc::SIGTERM);
    let _ = timeout(Duration::from_secs(5), child.wait()).await;
    if child.try_wait().expect("try_wait").is_none() {
        child.kill().await.ok();
    }

    let log_dir = home.path().join(".braid").join("logs");
    assert!(log_dir.exists(), "a rotating log directory must be created");
    let mut combined = String::new();
    let mut file_count = 0;
    for entry in std::fs::read_dir(&log_dir).expect("read log directory") {
        let path = entry.expect("log entry").path();
        if path.is_file() {
            file_count += 1;
            combined.push_str(&std::fs::read_to_string(&path).expect("read log file"));
        }
    }
    assert!(file_count > 0, "the rotating logger must create a log file");
    assert!(
        combined.contains(correlation_id),
        "a standard UUID correlation_id must survive verbatim: {combined}"
    );
    for secret in [
        hex_token.as_str(),
        base64url,
        authorization,
        cookie,
        subprotocol,
        server_password,
        basic_secret,
    ] {
        assert!(
            !combined.contains(secret),
            "credential must not reach the log file: {secret}"
        );
    }
    assert!(
        combined.contains("server password"),
        "the password label must stay readable: {combined}"
    );
    assert!(
        combined.contains("Basic"),
        "the Basic scheme label must stay readable: {combined}"
    );
    assert!(
        combined.contains("braid.v1"),
        "the protocol name must survive redaction: {combined}"
    );
    assert!(
        !combined.contains(&format!("auth.{subprotocol}")),
        "the auth. subprotocol must be redacted"
    );
    assert!(
        combined.contains("[redacted]"),
        "redaction must leave a visible marker: {combined}"
    );
}

/// AC-011: an environment credential alone authorizes a non-loopback bind without pairing or a
/// secret file; removing it from an otherwise empty host must still fail closed.
#[tokio::test]
async fn env_token_authorizes_non_loopback_bind_without_pair_or_file_secret() {
    let token = "0123456789abcdef".repeat(4);
    let home = tempfile::tempdir().expect("temp HOME");
    let (mut child, address, _) = spawn_serve_env(
        home.path(),
        &["--bind", "0.0.0.0:0"],
        &[("BRAID_AUTH_TOKEN", token.as_str())],
    )
    .await;
    let status = reqwest::Client::new()
        .get(format!("http://{}/api/health", dial_address(&address)))
        .bearer_auth(&token)
        .send()
        .await
        .expect("env-token health request")
        .status();
    assert_eq!(
        status,
        StatusCode::OK,
        "BRAID_AUTH_TOKEN must authorize a non-loopback bind without --pair"
    );
    child.kill().await.ok();

    let empty_home = tempfile::tempdir().expect("credential-free temp HOME");
    let result = timeout(
        Duration::from_secs(10),
        braid()
            .env("HOME", empty_home.path())
            .env_remove("BRAID_AUTH_TOKEN")
            .args(["serve", "--bind", "0.0.0.0:0"])
            .output(),
    )
    .await
    .expect("credential-free start must fail promptly")
    .expect("spawn braid serve");
    assert!(
        !result.status.success(),
        "a non-loopback bind with no credential must exit non-zero"
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(
        !stdout.contains("braid listening on http://"),
        "no listener may be printed without credentials: {stdout}"
    );
    let stderr = String::from_utf8_lossy(&result.stderr).to_ascii_lowercase();
    assert!(
        stderr.contains("auth") || stderr.contains("pair") || stderr.contains("token"),
        "the failure must explain the missing credential: {stderr}"
    );
}

/// The headless host must wire the same L4 capabilities and read-only workspace surface as the
/// embedded host; otherwise clients silently lose terminal, diff and attachment features.
#[cfg(unix)]
#[tokio::test]
async fn headless_host_advertises_l4_capabilities_and_workspace_listing() {
    let home = tempfile::tempdir().expect("temp HOME");
    let token = "0123456789abcdef".repeat(4);
    let (mut child, address, _) = spawn_serve_env(
        home.path(),
        &["--bind", "127.0.0.1:0"],
        &[("BRAID_AUTH_TOKEN", token.as_str())],
    )
    .await;
    let client = reqwest::Client::new();
    let mut ws = ws_connect(&address, &token).await;
    let hello = ws_call(
        &mut ws,
        1,
        "session.hello",
        json!({
            "client_name": "wiring-test",
            "protocol_version": 3,
            "min_compatible_protocol": 3,
        }),
    )
    .await;
    let capabilities = &hello["host"]["capabilities"];
    assert_eq!(capabilities["supports_pty"], json!(true), "{capabilities}");
    assert_eq!(
        capabilities["supports_paginated_diff"],
        json!(true),
        "{capabilities}"
    );
    assert_eq!(capabilities["supports_attachments"], json!(true));
    assert_eq!(
        capabilities["max_attachment_bytes"],
        json!(10 * 1024 * 1024)
    );

    let project: Value = client
        .post(format!("http://{address}/api/projects"))
        .bearer_auth(&token)
        .json(&json!({
            "name": "headless-wiring",
            "root_path": home.path().to_string_lossy(),
            "default_branch": "main",
        }))
        .send()
        .await
        .expect("create project")
        .json()
        .await
        .expect("project body");
    let project_id = project["project_id"].as_str().expect("project id");
    let workspaces = client
        .get(format!(
            "http://{address}/api/projects/{project_id}/workspaces"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .expect("workspace listing")
        .json::<Value>()
        .await
        .expect("workspace body");
    assert!(
        workspaces["workspaces"].is_array(),
        "the headless host must expose the workspace listing: {workspaces}"
    );
    child.kill().await.ok();
}

/// AC-005: a disk edit inside a watched workspace reaches a subscribed thread as a transient
/// `workspace_files_changed` frame through the real bridge the headless host starts at boot.
#[cfg(unix)]
#[tokio::test]
async fn workspace_watcher_bridge_publishes_workspace_files_changed() {
    let home = tempfile::tempdir().expect("temp HOME");
    let repo = tempfile::tempdir_in(home.path()).expect("temp git repo");
    let init = std::process::Command::new("git")
        .args(["init", "-q", "-b", "main", "."])
        .current_dir(repo.path())
        .output()
        .expect("git init");
    assert!(
        init.status.success(),
        "git init must succeed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let (mut child, address, code) =
        spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
    let client = reqwest::Client::new();
    let token = redeem(&client, &address, &code).await;

    let project: Value = client
        .post(format!("http://{address}/api/projects"))
        .bearer_auth(&token)
        .json(&json!({
            "name": "watcher-bridge",
            "root_path": repo.path().to_string_lossy(),
            "default_branch": "main",
        }))
        .send()
        .await
        .expect("create project")
        .json()
        .await
        .expect("project json");
    let project_id = project["project_id"].as_str().expect("project id");

    let mut ws = ws_connect(&address, &token).await;
    let thread = ws_call(
        &mut ws,
        1,
        "thread.create",
        json!({
            "project_id": project_id,
            "title": "watcher-bridge",
            "provider": "codex",
            "model": "model-a",
            "reasoning_effort": null,
            "permission_mode": "supervised",
            "interaction_mode": "normal",
        }),
    )
    .await;
    let thread_id = thread["data"]["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let snapshot = ws_call(
        &mut ws,
        2,
        "thread.subscribe",
        json!({ "thread_id": thread_id, "last_seq": 0 }),
    )
    .await;
    let workspace_id = snapshot["thread"]["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_owned();

    std::fs::write(repo.path().join("watched.txt"), "changed\n").expect("write watched file");

    let deadline = Instant::now() + Duration::from_secs(6);
    let mut saw_change = false;
    while Instant::now() < deadline {
        let frame = match timeout(Duration::from_millis(500), ws_read(&mut ws)).await {
            Ok(value) => value,
            Err(_) => continue,
        };
        if frame.get("method").and_then(Value::as_str) == Some("braid.event")
            && frame["event"]["type"] == json!("workspace_files_changed")
            && frame["event"]["workspace_id"] == json!(workspace_id)
            && frame["stream_id"]
                .as_str()
                .is_some_and(|stream| stream.contains(&thread_id))
        {
            saw_change = true;
            break;
        }
    }
    assert!(
        saw_change,
        "a disk edit must publish workspace_files_changed on the subscribed thread stream"
    );
    child.kill().await.ok();
}

/// AC-001: SIGTERM shutdown terminates an active PTY's Unix child tree, including a grandchild
/// that ignores SIGHUP and therefore would survive the terminal master closing on its own.
#[cfg(unix)]
#[tokio::test]
async fn sigterm_terminates_active_pty_process_group() {
    let home = tempfile::tempdir().expect("temp HOME");
    let pid_file = home.path().join("pty-grandchild.pid");
    let pid_arg = pid_file.to_string_lossy().into_owned();
    let (mut child, address, code) = spawn_serve_env(
        home.path(),
        &["--bind", "127.0.0.1:0", "--pair"],
        &[("BRAID_TEST_PTY_PID", pid_arg.as_str())],
    )
    .await;
    let server_pid = child.id().expect("server pid");
    let client = reqwest::Client::new();
    let token = redeem(&client, &address, &code).await;

    let project: Value = client
        .post(format!("http://{address}/api/projects"))
        .bearer_auth(&token)
        .json(&json!({
            "name": "pty-shutdown",
            "root_path": home.path().to_string_lossy(),
            "default_branch": "main",
        }))
        .send()
        .await
        .expect("create project")
        .json()
        .await
        .expect("project json");
    let project_id = project["project_id"].as_str().expect("project id");
    let workspaces: Value = client
        .get(format!(
            "http://{address}/api/projects/{project_id}/workspaces"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .expect("list workspaces")
        .json()
        .await
        .expect("workspaces json");
    let workspace_id = workspaces["workspaces"][0]["workspace_id"]
        .as_str()
        .expect("workspace id");

    let session: Value = client
        .post(format!(
            "http://{address}/api/workspaces/{workspace_id}/pty"
        ))
        .bearer_auth(&token)
        .json(&json!({ "workspace_id": workspace_id }))
        .send()
        .await
        .expect("create pty")
        .json()
        .await
        .expect("pty json");
    let session_id = session["session_id"].as_str().expect("session id");

    let mut pty = ws_connect_path(&address, &token, &format!("/ws/pty/{session_id}")).await;
    let command = "( sh -c 'trap \"\" HUP; echo $$ > \"$BRAID_TEST_PTY_PID\"; while :; do sleep 1; done' ) &\n";
    ws_send_opcode(&mut pty, 0x2, command.as_bytes()).await;

    let deadline = Instant::now() + Duration::from_secs(10);
    while !pid_file.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(pid_file.exists(), "the PTY grandchild must record its pid");
    let grandchild: u32 = std::fs::read_to_string(&pid_file)
        .expect("read pid")
        .trim()
        .parse()
        .expect("numeric pid");
    assert!(
        process_alive(grandchild),
        "the PTY grandchild must be alive before shutdown"
    );
    kill(server_pid, libc::SIGTERM);
    let reaper = tokio::spawn(async move { child.wait().await });
    let _ = timeout(Duration::from_secs(5), reaper).await;
    assert!(
        !process_alive(server_pid),
        "the host must exit after SIGTERM"
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(grandchild) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !process_alive(grandchild),
        "host shutdown must terminate the active PTY child process group"
    );
}
