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
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

/// The CLI binary under test, supplied by Cargo for the `braid` bin target.
fn braid() -> Command {
    Command::new(env!("CARGO_BIN_EXE_braid"))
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

    let wants_pair = args.iter().any(|arg| *arg == "--pair");
    let mut address = String::new();
    let mut code = String::new();
    loop {
        let line = timeout(Duration::from_secs(10), receiver.recv())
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
    let (mut child, address, code) = spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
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
    let (mut child, address, code) = spawn_serve(home.path(), &["--bind", "127.0.0.1:0", "--pair"]).await;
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
    let token_id = row["token_id"].as_str().expect("string token_id").to_string();

    let revoked = braid()
        .env("HOME", home.path())
        .args(["auth", "revoke", &token_id])
        .output()
        .await
        .expect("braid auth revoke");
    assert!(revoked.status.success(), "auth revoke must exit successfully");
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
    assert_eq!(status, StatusCode::OK, "BRAID_AUTH_TOKEN must work as Bearer");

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
        let read = timeout(Duration::from_secs(10), stdout.read_line(&mut line))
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
    assert!(!logs.contains(&nonce), "raw auth token must be redacted from logs");
    assert!(!logs.contains(&code), "pairing code must be redacted from logs");
}

#[tokio::test]
async fn non_loopback_bind_fails_closed() {
    let home = tempfile::tempdir().expect("temp HOME");
    let result = timeout(
        Duration::from_secs(5),
        braid()
            .env("HOME", home.path())
            .args(["serve", "--bind", "0.0.0.0:0"])
            .output(),
    )
    .await
    .expect("non-loopback bind must fail within 5s")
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
    for (ordinal, status) in ["preparing", "running", "waiting_approval"].iter().enumerate() {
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

    // The second host reconciles before it prints its listening banner.
    let (mut second, _, _) = spawn_serve(home.path(), &["--bind", "127.0.0.1:0"]).await;
    second.kill().await.ok();

    let reopened = Storage::open(config).await.expect("reopen storage");
    for ordinal in 0..3 {
        let turn = reopened
            .get_turn(&format!("turn-active-{ordinal}"))
            .await
            .expect("read active turn")
            .expect("active turn survives restart");
        assert_eq!(
            turn.status,
            TurnStatus::Interrupted,
            "unfinished turns must be interrupted, never auto-restarted"
        );
    }
    let queued = reopened
        .get_turn("turn-queued")
        .await
        .expect("read queued turn")
        .expect("queued turn survives restart");
    assert_eq!(queued.status, TurnStatus::Queued, "queued turns stay untouched");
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
    assert_eq!(thread.status, ThreadStatus::Interrupted);
    assert!(thread.queue_held, "recovery must hold the queue");
}
