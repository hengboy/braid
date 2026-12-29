//! Behavior tests for staged watchdog timing, early failure detection, process reaping and
//! portable executable discovery.
//!
//! Subprocess behavior is driven only through the public adapter API against the dependency-free
//! fake Claude CLI; discovery is driven through the public `executable` module.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;

use braid_adapters::claude_cli::ClaudeCliAdapter;
use braid_adapters::executable;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, TurnContext};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalOutcome, InteractionMode, PermissionMode, UserMessage,
};
use serde_json::Value;
use tokio::sync::{Mutex, mpsc};

const HARNESS: Duration = Duration::from_secs(5);
const LONG_STREAMING: Duration = Duration::from_secs(10);

// PATH is process-global: the symlink test's mutation window must not overlap any other spawn
// that resolves its program through PATH in this binary.
static PATH_LOCK: Mutex<()> = Mutex::const_new(());

async fn with_path_lock<T>(future: impl Future<Output = T>) -> T {
    let _guard = PATH_LOCK.lock().await;
    future.await
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_claude_cli.mjs")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock is after the epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("braid-watchdog-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn context(dir: &Path, turn: &str, extra_env: Vec<(String, String)>) -> TurnContext {
    let mut env = vec![(
        "FAKE_CLAUDE_LOG".to_owned(),
        dir.join(format!("{turn}.log"))
            .to_string_lossy()
            .into_owned(),
    )];
    env.extend(extra_env);
    TurnContext {
        thread_id: format!("thread-{turn}"),
        turn_id: turn.to_owned(),
        provider_session_id: None,
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "claude-fake".to_owned(),
        reasoning_effort: Some("high".to_owned()),
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.to_path_buf(),
        env,
        resolved_attachments: vec![],
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: false,
    }
}

/// The expected public builder takes `(streaming, reasoning, tool_running)` in that order.
fn adapter(streaming: Duration, reasoning: Duration, tool_running: Duration) -> ClaudeCliAdapter {
    ClaudeCliAdapter::with_command("node", vec![fixture().to_string_lossy().into_owned()])
        .with_watchdog_timeouts(streaming, reasoning, tool_running)
}

fn log_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn logged_pid(dir: &Path, turn: &str) -> String {
    log_lines(&dir.join(format!("{turn}.log")))
        .iter()
        .find_map(|entry| entry.get("pid").and_then(Value::as_u64))
        .unwrap_or_else(|| panic!("fixture did not log its pid for {turn}"))
        .to_string()
}

fn is_terminal(event: &NormalizedAgentEvent) -> bool {
    matches!(
        event,
        NormalizedAgentEvent::TurnCompleted { .. }
            | NormalizedAgentEvent::TurnFailed { .. }
            | NormalizedAgentEvent::AuthRequired { .. }
    )
}

async fn next_event(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
    predicate: impl Fn(&NormalizedAgentEvent) -> bool,
    limit: Duration,
) -> Option<NormalizedAgentEvent> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Some(event)) if predicate(&event) => return Some(event),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return None,
        }
    }
}

async fn terminal(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
    limit: Duration,
) -> NormalizedAgentEvent {
    tokio::time::timeout(limit, async {
        loop {
            match rx.recv().await {
                Some(event) if is_terminal(&event) => return event,
                Some(_) => {}
                None => panic!("event stream closed before a terminal event"),
            }
        }
    })
    .await
    .expect("turn should reach a terminal event within the harness timeout")
}

#[cfg(unix)]
async fn alive(pid: &str) -> bool {
    let _guard = PATH_LOCK.lock().await;
    StdCommand::new("ps")
        .args(["-p", pid])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
async fn wait_gone(pid: &str, limit: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if !alive(pid).await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn waiting_approval_pauses_every_stage_budget() {
    let dir = temp_dir("approval-pause");
    let cli = adapter(
        Duration::from_millis(150),
        Duration::from_millis(450),
        Duration::from_millis(600),
    );
    let (tx, mut rx) = mpsc::channel(64);
    let handle = with_path_lock(cli.start_turn(
        context(
            &dir,
            "approval",
            vec![("FAKE_CLAUDE_APPROVAL".to_owned(), "1".to_owned())],
        ),
        tx,
    ))
    .await
    .expect("start approval turn");
    assert!(
        next_event(
            &mut rx,
            |event| matches!(event, NormalizedAgentEvent::ApprovalRequested { .. }),
            HARNESS,
        )
        .await
        .is_some(),
        "approval request should arrive"
    );

    let mut during_wait = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(event) = rx.try_recv() {
            during_wait.push(event);
        }
        tokio::time::sleep(Duration::from_millis(900)).await;
        while let Ok(event) = rx.try_recv() {
            during_wait.push(event);
        }
    })
    .await
    .expect("approval wait should be observable longer than every stage budget");
    assert!(
        !during_wait.iter().any(is_terminal),
        "WaitingApproval must pause all stage timers: {during_wait:?}"
    );

    cli.respond_approval(
        &handle,
        "req-1",
        ApprovalDecision {
            outcome: ApprovalOutcome::Approved,
            ..Default::default()
        },
    )
    .await
    .expect("respond approval");
    let done = terminal(&mut rx, HARNESS).await;
    assert!(
        matches!(done, NormalizedAgentEvent::TurnCompleted { .. }),
        "turn should complete after approval: {done:?}"
    );
}

#[tokio::test]
async fn tool_running_outlives_streaming_but_fails_on_its_own_budget() {
    let dir = temp_dir("tool-stage");
    let cli = adapter(
        Duration::from_millis(150),
        Duration::from_secs(10),
        Duration::from_millis(600),
    );
    let (tx, mut rx) = mpsc::channel(64);
    with_path_lock(cli.start_turn(
        context(
            &dir,
            "tool",
            vec![("FAKE_CLAUDE_STAGE".to_owned(), "tool".to_owned())],
        ),
        tx,
    ))
    .await
    .expect("start tool turn");
    assert!(
        next_event(
            &mut rx,
            |event| matches!(event, NormalizedAgentEvent::ToolStarted { .. }),
            HARNESS,
        )
        .await
        .is_some(),
        "ToolStarted should arrive"
    );

    let mut early = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(event) = rx.try_recv() {
            early.push(event);
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
        while let Ok(event) = rx.try_recv() {
            early.push(event);
        }
    })
    .await
    .expect("tool stage should remain observable past the streaming budget");
    assert!(
        !early.iter().any(is_terminal),
        "ToolRunning must not use the Streaming budget: {early:?}"
    );

    let failed = terminal(&mut rx, Duration::from_millis(1500)).await;
    match failed {
        NormalizedAgentEvent::TurnFailed { error_code, .. } => {
            assert!(
                !error_code.is_empty(),
                "tool silence should carry an error code"
            );
        }
        other => panic!("expected TurnFailed for tool silence, got {other:?}"),
    }
}

#[tokio::test]
async fn reasoning_outlives_streaming_but_fails_on_its_own_budget() {
    let dir = temp_dir("reasoning-stage");
    let cli = adapter(
        Duration::from_millis(150),
        Duration::from_millis(600),
        Duration::from_secs(10),
    );
    let (tx, mut rx) = mpsc::channel(64);
    with_path_lock(cli.start_turn(
        context(
            &dir,
            "reasoning",
            vec![("FAKE_CLAUDE_STAGE".to_owned(), "reasoning".to_owned())],
        ),
        tx,
    ))
    .await
    .expect("start reasoning turn");
    assert!(
        next_event(
            &mut rx,
            |event| matches!(event, NormalizedAgentEvent::ReasoningDelta { .. }),
            HARNESS,
        )
        .await
        .is_some(),
        "ReasoningDelta should arrive"
    );

    let mut early = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(event) = rx.try_recv() {
            early.push(event);
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
        while let Ok(event) = rx.try_recv() {
            early.push(event);
        }
    })
    .await
    .expect("reasoning stage should remain observable past the streaming budget");
    assert!(
        !early.iter().any(is_terminal),
        "Reasoning must not use the Streaming budget: {early:?}"
    );

    let failed = terminal(&mut rx, Duration::from_millis(1500)).await;
    match failed {
        NormalizedAgentEvent::TurnFailed { error_code, .. } => {
            assert!(
                !error_code.is_empty(),
                "reasoning silence should carry an error code"
            );
        }
        other => panic!("expected TurnFailed for reasoning silence, got {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stderr_auth_failure_surfaces_before_streaming_timeout_and_kills_child() {
    let dir = temp_dir("stderr-auth");
    let cli = adapter(LONG_STREAMING, LONG_STREAMING, LONG_STREAMING);
    let (tx, mut rx) = mpsc::channel(64);
    with_path_lock(cli.start_turn(
        context(
            &dir,
            "auth",
            vec![("FAKE_CLAUDE_STDERR_AUTH".to_owned(), "1".to_owned())],
        ),
        tx,
    ))
    .await
    .expect("start stderr-auth turn");

    let auth = tokio::time::timeout(Duration::from_millis(1500), async {
        loop {
            match rx.recv().await {
                Some(event @ NormalizedAgentEvent::AuthRequired { .. }) => return event,
                Some(_) => {}
                None => panic!("event stream closed before AuthRequired"),
            }
        }
    })
    .await
    .expect("stderr auth text must surface well before the streaming timeout");
    let NormalizedAgentEvent::AuthRequired { message } = auth else {
        unreachable!()
    };
    let lowered = message.to_lowercase();
    assert!(
        lowered.contains("login") || lowered.contains("auth"),
        "auth message should be actionable: {message}"
    );
    let pid = logged_pid(&dir, "auth");
    assert!(
        wait_gone(&pid, Duration::from_secs(3)).await,
        "auth failure must terminate the child"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn unexpected_stdout_eof_fails_the_turn_and_reaps_the_child() {
    let dir = temp_dir("stdout-eof");
    let cli = adapter(LONG_STREAMING, LONG_STREAMING, LONG_STREAMING);
    let (tx, mut rx) = mpsc::channel(64);
    with_path_lock(cli.start_turn(
        context(
            &dir,
            "eof",
            vec![("FAKE_CLAUDE_STDOUT_EOF".to_owned(), "1".to_owned())],
        ),
        tx,
    ))
    .await
    .expect("start stdout-eof turn");

    let failed = terminal(&mut rx, Duration::from_millis(1500)).await;
    assert!(
        matches!(failed, NormalizedAgentEvent::TurnFailed { .. }),
        "unexpected stdout EOF must fail the turn promptly: {failed:?}"
    );
    let pid = logged_pid(&dir, "eof");
    assert!(
        wait_gone(&pid, Duration::from_secs(3)).await,
        "child must be gone after unexpected EOF"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn idle_reaper_reaps_only_completed_children() {
    let dir = temp_dir("idle-reap");
    let cli = adapter(LONG_STREAMING, LONG_STREAMING, LONG_STREAMING)
        .with_idle_reap_secs(Duration::from_millis(120));

    let (tx_done, mut rx_done) = mpsc::channel(64);
    with_path_lock(cli.start_turn(context(&dir, "completed", vec![]), tx_done))
        .await
        .expect("start completed turn");
    let done = terminal(&mut rx_done, HARNESS).await;
    assert!(
        matches!(done, NormalizedAgentEvent::TurnCompleted { .. }),
        "turn should complete: {done:?}"
    );
    let idle_pid = logged_pid(&dir, "completed");
    assert!(
        alive(&idle_pid).await,
        "completed child should stay until reaped"
    );

    let (tx_active, mut rx_active) = mpsc::channel(64);
    with_path_lock(cli.start_turn(
        context(
            &dir,
            "active",
            vec![("FAKE_CLAUDE_APPROVAL".to_owned(), "1".to_owned())],
        ),
        tx_active,
    ))
    .await
    .expect("start active turn");
    let mut session = None;
    let mut approving = false;
    tokio::time::timeout(HARNESS, async {
        while session.is_none() || !approving {
            match rx_active.recv().await {
                Some(NormalizedAgentEvent::TurnStarted {
                    provider_session_id,
                }) => session = provider_session_id,
                Some(NormalizedAgentEvent::ApprovalRequested { .. }) => approving = true,
                Some(_) => {}
                None => panic!("active turn stream closed"),
            }
        }
    })
    .await
    .expect("active turn should start and request approval");
    let active_pid = logged_pid(&dir, "active");
    assert!(alive(&active_pid).await, "active child should be alive");

    let _ = cli.reap_idle_once().await;
    assert!(
        wait_gone(&idle_pid, Duration::from_secs(3)).await,
        "completed idle child should be reaped"
    );
    assert!(
        alive(&active_pid).await,
        "active turn's child must not be reaped"
    );

    cli.close_session(&session.expect("active session"))
        .await
        .expect("close active session");
    assert!(
        wait_gone(&active_pid, Duration::from_secs(3)).await,
        "explicit close must terminate the active child"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn explicit_close_terminates_a_completed_child_without_waiting_for_idle_reap() {
    let dir = temp_dir("explicit-close");
    let cli = adapter(LONG_STREAMING, LONG_STREAMING, LONG_STREAMING)
        .with_idle_reap_secs(Duration::from_secs(60));
    let (tx, mut rx) = mpsc::channel(64);
    with_path_lock(cli.start_turn(context(&dir, "close", vec![]), tx))
        .await
        .expect("start close turn");

    let mut session = None;
    tokio::time::timeout(HARNESS, async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnStarted {
                    provider_session_id,
                }) => session = provider_session_id,
                Some(event) if is_terminal(&event) => break,
                Some(_) => {}
                None => panic!("event stream closed before completion"),
            }
        }
    })
    .await
    .expect("turn should complete");
    let pid = logged_pid(&dir, "close");
    assert!(
        alive(&pid).await,
        "completed child should stay alive before close"
    );

    cli.close_session(&session.expect("completed session"))
        .await
        .expect("close completed session");
    assert!(
        wait_gone(&pid, Duration::from_secs(3)).await,
        "close_session must terminate the completed child promptly"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_reaps_a_grandchild_that_the_fixture_never_kills() {
    let dir = temp_dir("tree");
    let grandchild_pid_file = dir.join("grandchild.pid");
    let cli = adapter(LONG_STREAMING, LONG_STREAMING, LONG_STREAMING);
    let (tx, mut rx) = mpsc::channel(64);
    let handle = with_path_lock(cli.start_turn(
        context(
            &dir,
            "tree",
            vec![
                ("FAKE_CLAUDE_APPROVAL".to_owned(), "1".to_owned()),
                ("FAKE_CLAUDE_TREE_CHILD".to_owned(), "1".to_owned()),
                (
                    "FAKE_CLAUDE_CHILD_PID_FILE".to_owned(),
                    grandchild_pid_file.to_string_lossy().into_owned(),
                ),
            ],
        ),
        tx,
    ))
    .await
    .expect("start process-tree turn");
    assert!(
        next_event(
            &mut rx,
            |event| matches!(event, NormalizedAgentEvent::ApprovalRequested { .. }),
            HARNESS,
        )
        .await
        .is_some(),
        "turn should be live before cancellation"
    );
    tokio::time::timeout(HARNESS, async {
        while !grandchild_pid_file.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("fixture should publish the grandchild pid");
    let grandchild = std::fs::read_to_string(&grandchild_pid_file)
        .expect("grandchild pid file")
        .trim()
        .to_owned();
    let leader = logged_pid(&dir, "tree");
    assert!(
        alive(&leader).await && alive(&grandchild).await,
        "tree should be live before cancel"
    );

    cli.cancel(&handle).await.expect("cancel turn");
    assert!(
        wait_gone(&leader, Duration::from_secs(3)).await,
        "process leader must be gone after cancel"
    );
    assert!(
        wait_gone(&grandchild, Duration::from_secs(3)).await,
        "grandchild must be gone after cancel"
    );
}

fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[test]
fn cmd_shim_resolves_to_its_target_executable() {
    let dir = temp_dir("cmd-shim");
    let shim = dir.join("tool.cmd");
    std::fs::write(
        &shim,
        "@ECHO off\nSETLOCAL\nSET \"_prog=C:\\tools\\node.exe\"\n\"%_prog%\" \"%dp0%\\tool.js\" %*\n",
    )
    .expect("write cmd shim");
    let target = executable::resolve_shim_target(&shim).expect("cmd shim should resolve");
    assert_eq!(normalized(&target), "C:/tools/node.exe");
}

#[test]
fn powershell_shim_resolves_to_its_target_executable() {
    let dir = temp_dir("ps1-shim");
    let shim = dir.join("tool.ps1");
    std::fs::write(
        &shim,
        "#!/usr/bin/env pwsh\n$basedir=Split-Path $MyInvocation.MyCommand.Definition -Parent\n& \"C:\\tools\\node.exe\" \"$basedir\\tool.js\" $args\nexit $LASTEXITCODE\n",
    )
    .expect("write ps1 shim");
    let target = executable::resolve_shim_target(&shim).expect("ps1 shim should resolve");
    assert_eq!(normalized(&target), "C:/tools/node.exe");
}

#[test]
fn shim_relative_target_resolves_next_to_the_shim() {
    let dir = temp_dir("relative-shim");
    let shim = dir.join("tool.cmd");
    std::fs::write(&shim, "@echo off\n\"%~dp0node.exe\" %*\n").expect("write relative shim");
    let target = executable::resolve_shim_target(&shim).expect("relative shim should resolve");
    assert_eq!(normalized(&target), normalized(&dir.join("node.exe")));
}

#[test]
fn shim_without_a_target_resolves_to_none() {
    let dir = temp_dir("no-target-shim");
    let shim = dir.join("plain.cmd");
    std::fs::write(&shim, "@echo off\necho hello\n").expect("write shim");
    assert!(
        executable::resolve_shim_target(&shim).is_none(),
        "shim with no executable target must not resolve"
    );
}

#[cfg(unix)]
struct PathGuard(Option<std::ffi::OsString>);

#[cfg(unix)]
impl Drop for PathGuard {
    fn drop(&mut self) {
        if let Some(value) = &self.0 {
            // Restore before PATH_LOCK is released so no other test sees the mutated PATH.
            unsafe {
                std::env::set_var("PATH", value);
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn find_executable_observes_a_replaced_symlink_target() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("realpath");
    let bin = dir.join("bin");
    let v1 = dir.join("v1");
    let v2 = dir.join("v2");
    for path in [&bin, &v1, &v2] {
        std::fs::create_dir_all(path).expect("create discovery dir");
    }
    for (folder, version) in [(&v1, "one"), (&v2, "two")] {
        let script = folder.join("tool");
        std::fs::write(&script, format!("#!/bin/sh\necho {version}\n")).expect("write tool");
        let mut permissions = std::fs::metadata(&script)
            .expect("tool metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).expect("make tool executable");
    }
    let link = bin.join("tool");
    std::os::unix::fs::symlink(v1.join("tool"), &link).expect("create first symlink");

    let previous = std::env::var_os("PATH");
    let _path_lock = PATH_LOCK.lock().await;
    let _guard = PathGuard(previous);
    // SAFETY: PATH_LOCK serializes this mutation with every other PATH consumer in the binary,
    // and PathGuard restores the original value before releasing the lock.
    unsafe {
        std::env::set_var("PATH", &bin);
    }

    let first = executable::find_executable("tool").expect("first lookup should find the tool");
    assert_eq!(
        std::fs::canonicalize(&first).expect("canonicalize first"),
        std::fs::canonicalize(v1.join("tool")).expect("canonicalize v1"),
        "first lookup should follow the original symlink"
    );

    std::fs::remove_file(&link).expect("remove first symlink");
    std::os::unix::fs::symlink(v2.join("tool"), &link).expect("create replacement symlink");

    let second = executable::find_executable("tool").expect("second lookup should find the tool");
    assert_eq!(
        std::fs::canonicalize(&second).expect("canonicalize second"),
        std::fs::canonicalize(v2.join("tool")).expect("canonicalize v2"),
        "second lookup must observe the replaced symlink target, not a cached path"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn claude_adapter_observes_a_replaced_symlink_target() {
    use std::os::unix::fs::PermissionsExt;

    use braid_protocol::host::ProviderHealthStatus;

    let dir = temp_dir("claude-realpath");
    let bin = dir.join("bin");
    let v1 = dir.join("v1");
    let v2 = dir.join("v2");
    for path in [&bin, &v1, &v2] {
        std::fs::create_dir_all(path).expect("create discovery dir");
    }
    for (folder, version) in [(&v1, "1.0.0"), (&v2, "2.0.0")] {
        let script = folder.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n--version) echo \"{version} (Claude Code)\" ;;\nauth) echo '{{\"loggedIn\":true}}' ;;\n*) exit 1 ;;\nesac\n"
            ),
        )
        .expect("write claude fixture");
        let mut permissions = std::fs::metadata(&script)
            .expect("claude fixture metadata")
            .permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).expect("make claude fixture executable");
    }
    let link = bin.join("claude");
    std::os::unix::fs::symlink(v1.join("claude"), &link).expect("create first symlink");

    let previous = std::env::var_os("PATH");
    let _path_lock = PATH_LOCK.lock().await;
    let _guard = PathGuard(previous);
    // SAFETY: PATH_LOCK serializes this mutation with every other PATH consumer in the binary,
    // and PathGuard restores the original value before releasing the lock.
    unsafe {
        std::env::set_var("PATH", &bin);
    }

    let adapter = ClaudeCliAdapter::new();
    let first = adapter.probe_health().await;
    assert_eq!(first.status, ProviderHealthStatus::Ready);
    assert_eq!(first.detail.as_deref(), Some("1.0.0 (Claude Code)"));

    std::fs::remove_file(&link).expect("remove first symlink");
    std::os::unix::fs::symlink(v2.join("claude"), &link).expect("create replacement symlink");

    let second = adapter.probe_health().await;
    assert_eq!(second.status, ProviderHealthStatus::Ready);
    assert_eq!(
        second.detail.as_deref(),
        Some("2.0.0 (Claude Code)"),
        "the adapter must re-resolve PATH after a symlink upgrade instead of reusing a cached target"
    );
}
