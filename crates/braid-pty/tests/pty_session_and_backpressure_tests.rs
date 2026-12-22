//! Behavior tests for workspace PTY sessions, retained replay buffers and backpressure bounds.
//! Traceability: REQ-006 -> AC-010/AC-011.
//! All assertions drive real Unix shells in real temporary directories through the public API.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use braid_core::ports::{PortError, QuickActionRunnerPort, QuickActionSpawnRequest};
use braid_protocol::domain::QuickActionCommand;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{PtySessionInfo, PtySessionStatus};
use braid_pty::{PtyAttachment, PtyError, PtyManager, PtyManagerConfig};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

const MAX_FRAME: usize = 64 * 1024;

fn config(max_sessions: usize, exited_ttl: Duration, exited_capacity: usize) -> PtyManagerConfig {
    PtyManagerConfig {
        max_sessions,
        exited_ttl,
        exited_capacity,
        ..PtyManagerConfig::default()
    }
}

fn long_retention() -> Duration {
    Duration::from_secs(300)
}

fn temp_root(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("braid-pty-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create temporary workspace");
    root
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

fn pty_code<T: std::fmt::Debug>(result: Result<T, PtyError>) -> ErrorCode {
    result.expect_err("expected a PTY error").code()
}

fn port_code<T: std::fmt::Debug>(result: Result<T, PortError>) -> ErrorCode {
    result.expect_err("expected a port error").code
}

async fn collect_until(
    mut output: mpsc::Receiver<Vec<u8>>,
    budget: Duration,
    mut done: impl FnMut(&[u8], &[u8]) -> bool,
) -> (Vec<Vec<u8>>, Vec<u8>) {
    let deadline = Instant::now() + budget;
    let mut frames = Vec::new();
    let mut all = Vec::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match timeout(remaining, output.recv()).await {
            Ok(Some(frame)) => {
                all.extend_from_slice(&frame);
                let finished = done(&frame, &all);
                frames.push(frame);
                if finished {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    (frames, all)
}

async fn wait_exited(
    manager: &PtyManager,
    workspace_id: &str,
    session_id: &str,
    budget: Duration,
) -> PtySessionInfo {
    let deadline = Instant::now() + budget;
    loop {
        let sessions = manager.list_sessions(workspace_id).await;
        if let Some(info) = sessions
            .sessions
            .iter()
            .find(|s| s.session_id == session_id && s.status == PtySessionStatus::Exited)
        {
            return info.clone();
        }
        if Instant::now() >= deadline {
            panic!("session {session_id} did not report exited within {budget:?}");
        }
        sleep(Duration::from_millis(10)).await;
    }
}

fn action_request(workspace_id: &str, root: &Path) -> QuickActionSpawnRequest {
    QuickActionSpawnRequest {
        workspace_id: workspace_id.to_owned(),
        worktree_path: root.to_path_buf(),
        action_id: "greet".to_owned(),
        commands: vec![QuickActionCommand {
            action_id: "greet".to_owned(),
            command: "printf".to_owned(),
            args: vec!["spawn-action-marker\n".to_owned()],
            cwd: ".".to_owned(),
            env: BTreeMap::new(),
        }],
    }
}

#[tokio::test]
async fn create_write_attach_close_roundtrip() {
    let root = temp_root("roundtrip");
    let workspace = "ws-roundtrip";
    let manager = PtyManager::new(config(8, long_retention(), 32));

    let created = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("create running session");
    assert_eq!(created.status, PtySessionStatus::Running);
    assert!(!created.session_id.is_empty());
    let listed = manager.list_sessions(workspace).await;
    assert!(
        listed
            .sessions
            .iter()
            .any(|s| s.session_id == created.session_id && s.status == PtySessionStatus::Running)
    );

    let attachment: PtyAttachment = manager
        .attach(&created.session_id)
        .await
        .expect("attach before writing");
    assert_eq!(attachment.exit_code, None);

    manager
        .write_input(&created.session_id, b"printf 'hello-pty\n'\n")
        .await
        .expect("write printf");
    let (frames, bytes) = collect_until(attachment.output, Duration::from_secs(20), |_, all| {
        contains(all, b"hello-pty")
    })
    .await;
    assert!(!frames.is_empty(), "no PTY frames arrived");
    assert!(
        contains(&bytes, b"hello-pty"),
        "output missed marker: {bytes:?}"
    );

    manager
        .close_session(&created.session_id)
        .await
        .expect("close session");
    assert!(
        manager
            .list_sessions(workspace)
            .await
            .sessions
            .iter()
            .all(|s| s.session_id != created.session_id)
    );
    assert!(
        !manager
            .has_running_pty(workspace)
            .await
            .expect("has running pty")
    );
    assert_eq!(
        pty_code(manager.close_session(&created.session_id).await),
        ErrorCode::NotFound,
        "closing an unknown session must be NotFound"
    );
}

#[tokio::test]
async fn short_command_exit_is_replayed_to_a_late_attach() {
    let root = temp_root("replay");
    let workspace = "ws-replay";
    let manager = PtyManager::new(config(8, long_retention(), 32));

    let created = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("create session");
    sleep(Duration::from_millis(100)).await;
    manager
        .write_input(&created.session_id, b"printf 'replay-marker\n'\nexit 3\n")
        .await
        .expect("write short command");

    let exited = wait_exited(
        &manager,
        workspace,
        &created.session_id,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(exited.exit_code, Some(3));

    let attachment = manager
        .attach(&created.session_id)
        .await
        .expect("late attach must replay retained output");
    assert_eq!(attachment.exit_code, Some(3));
    assert!(
        contains(&attachment.backlog, b"replay-marker"),
        "replay backlog missed marker: {:?}",
        attachment.backlog
    );
}

#[tokio::test]
async fn quota_counts_only_running_sessions() {
    let root = temp_root("quota");
    let workspace = "ws-quota";
    let manager = PtyManager::new(config(1, long_retention(), 32));

    let first = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("first session");
    assert_eq!(
        pty_code(manager.create_session(workspace, &root, 80, 24).await),
        ErrorCode::QuotaExceeded,
        "a second running shell must exceed quota"
    );
    assert_eq!(
        port_code(manager.spawn_action(action_request(workspace, &root)).await),
        ErrorCode::QuotaExceeded,
        "quick action spawn must share the running-session quota"
    );

    manager
        .write_input(&first.session_id, b"exit 0\n")
        .await
        .expect("exit first shell");
    wait_exited(
        &manager,
        workspace,
        &first.session_id,
        Duration::from_secs(10),
    )
    .await;
    assert!(
        !manager
            .has_running_pty(workspace)
            .await
            .expect("has running pty")
    );

    let second = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("exited session must not consume quota");
    assert_eq!(second.status, PtySessionStatus::Running);
    assert!(
        manager
            .has_running_pty(workspace)
            .await
            .expect("has running pty")
    );
}

#[tokio::test]
async fn exited_replay_expires_after_ttl() {
    let root = temp_root("ttl");
    let workspace = "ws-ttl";
    let manager = PtyManager::new(config(8, Duration::from_millis(300), 32));

    let created = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("create session");
    manager
        .write_input(&created.session_id, b"exit 0\n")
        .await
        .expect("exit shell");
    wait_exited(
        &manager,
        workspace,
        &created.session_id,
        Duration::from_secs(10),
    )
    .await;
    sleep(Duration::from_millis(900)).await;

    assert!(
        manager
            .list_sessions(workspace)
            .await
            .sessions
            .iter()
            .all(|s| s.session_id != created.session_id)
    );
    assert_eq!(
        pty_code(manager.attach(&created.session_id).await),
        ErrorCode::NotFound,
        "expired replay buffer must be evicted"
    );
}

#[tokio::test]
async fn exited_capacity_evicts_oldest_replay_buffer_first() {
    let root = temp_root("capacity");
    let workspace = "ws-capacity";
    let manager = PtyManager::new(config(8, long_retention(), 1));

    let oldest = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("first session");
    manager
        .write_input(&oldest.session_id, b"exit 0\n")
        .await
        .expect("exit first");
    wait_exited(
        &manager,
        workspace,
        &oldest.session_id,
        Duration::from_secs(10),
    )
    .await;

    let newest = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("second session after the first exited");
    manager
        .write_input(&newest.session_id, b"exit 0\n")
        .await
        .expect("exit second");
    wait_exited(
        &manager,
        workspace,
        &newest.session_id,
        Duration::from_secs(10),
    )
    .await;

    assert_eq!(
        pty_code(manager.attach(&oldest.session_id).await),
        ErrorCode::NotFound,
        "FIFO eviction must drop the oldest exited buffer"
    );
    let attachment = manager
        .attach(&newest.session_id)
        .await
        .expect("newest exited buffer must survive");
    assert_eq!(attachment.exit_code, Some(0));
}

#[tokio::test]
async fn purge_drops_one_workspace_and_keeps_another_workspace_running() {
    let root = temp_root("purge");
    let manager = PtyManager::new(config(8, long_retention(), 32));

    let exited = manager
        .create_session("ws-purge-exited", &root, 80, 24)
        .await
        .expect("exited workspace session");
    manager
        .write_input(&exited.session_id, b"exit 0\n")
        .await
        .expect("exit shell");
    wait_exited(
        &manager,
        "ws-purge-exited",
        &exited.session_id,
        Duration::from_secs(10),
    )
    .await;

    let running = manager
        .create_session("ws-purge-running", &root, 80, 24)
        .await
        .expect("running workspace session");

    manager
        .purge_exited_for_workspace("ws-purge-exited")
        .await
        .expect("purge exited buffers");
    assert_eq!(
        pty_code(manager.attach(&exited.session_id).await),
        ErrorCode::NotFound
    );
    assert!(
        manager
            .list_sessions("ws-purge-exited")
            .await
            .sessions
            .is_empty()
    );
    let listed = manager.list_sessions("ws-purge-running").await;
    assert!(
        listed
            .sessions
            .iter()
            .any(|s| s.session_id == running.session_id && s.status == PtySessionStatus::Running)
    );
    assert!(
        manager
            .has_running_pty("ws-purge-running")
            .await
            .expect("has running pty")
    );

    manager
        .close_session(&running.session_id)
        .await
        .expect("close running session");
}

#[tokio::test]
async fn create_resize_and_dead_session_bounds_are_enforced() {
    let root = temp_root("bounds");
    let workspace = "ws-bounds";
    let manager = PtyManager::new(config(8, long_retention(), 32));
    let out_of_range = [(0, 24), (501, 24), (80, 0), (80, 201)];

    for (cols, rows) in out_of_range {
        assert_eq!(
            pty_code(manager.create_session(workspace, &root, cols, rows).await),
            ErrorCode::ValidationFailed,
            "create {cols}x{rows} must be rejected"
        );
    }

    let session = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("valid create");
    manager
        .resize_session(&session.session_id, 100, 30)
        .await
        .expect("valid resize");
    for (cols, rows) in out_of_range {
        assert_eq!(
            pty_code(
                manager
                    .resize_session(&session.session_id, cols, rows)
                    .await
            ),
            ErrorCode::ValidationFailed,
            "resize {cols}x{rows} must be rejected"
        );
    }

    manager
        .write_input(&session.session_id, b"exit 4\n")
        .await
        .expect("exit shell");
    wait_exited(
        &manager,
        workspace,
        &session.session_id,
        Duration::from_secs(10),
    )
    .await;
    assert!(matches!(
        pty_code(
            manager
                .write_input(&session.session_id, b"echo after\n")
                .await
        ),
        ErrorCode::NotFound | ErrorCode::InvalidState
    ));
    assert!(matches!(
        pty_code(manager.resize_session(&session.session_id, 80, 24).await),
        ErrorCode::NotFound | ErrorCode::InvalidState
    ));

    assert_eq!(
        pty_code(manager.write_input("missing-session", b"x").await),
        ErrorCode::NotFound
    );
    assert_eq!(
        pty_code(manager.resize_session("missing-session", 80, 24).await),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn close_and_shutdown_terminate_long_running_children() {
    let root = temp_root("teardown");
    let manager = PtyManager::new(config(8, long_retention(), 32));

    let first = manager
        .create_session("ws-teardown-a", &root, 80, 24)
        .await
        .expect("first long-running shell");
    let second = manager
        .create_session("ws-teardown-b", &root, 80, 24)
        .await
        .expect("second long-running shell");
    manager
        .write_input(&first.session_id, b"sleep 60\n")
        .await
        .expect("start sleep in first shell");
    manager
        .write_input(&second.session_id, b"sleep 60\n")
        .await
        .expect("start sleep in second shell");

    manager
        .close_session(&first.session_id)
        .await
        .expect("close first child tree");
    assert!(
        manager
            .list_sessions("ws-teardown-a")
            .await
            .sessions
            .is_empty()
    );
    assert!(
        !manager
            .has_running_pty("ws-teardown-a")
            .await
            .expect("has running pty")
    );
    assert_eq!(
        pty_code(manager.attach(&first.session_id).await),
        ErrorCode::NotFound
    );
    assert!(
        manager
            .list_sessions("ws-teardown-b")
            .await
            .sessions
            .iter()
            .any(|s| s.session_id == second.session_id)
    );

    manager.shutdown().await;
    assert!(
        manager
            .list_sessions("ws-teardown-a")
            .await
            .sessions
            .is_empty()
    );
    assert!(
        manager
            .list_sessions("ws-teardown-b")
            .await
            .sessions
            .is_empty()
    );
    assert!(
        !manager
            .has_running_pty("ws-teardown-b")
            .await
            .expect("has running pty")
    );
    assert_eq!(
        pty_code(manager.attach(&second.session_id).await),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn high_rate_output_arrives_in_bounded_frames() {
    let root = temp_root("flood");
    let workspace = "ws-flood";
    let manager = PtyManager::new(config(8, long_retention(), 32));

    let session = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("create flood session");
    let attachment = manager
        .attach(&session.session_id)
        .await
        .expect("attach before flood");
    manager
        .write_input(
            &session.session_id,
            b"i=1; while [ $i -le 20000 ]; do echo line-$i; i=$((i+1)); done\n",
        )
        .await
        .expect("start output loop");

    let (frames, bytes) = collect_until(attachment.output, Duration::from_secs(30), |_, all| {
        contains(all, b"line-20000")
    })
    .await;

    assert!(contains(&bytes, b"line-1"), "flood output never arrived");
    assert!(
        frames.len() > 1,
        "high-rate output must arrive in multiple frames"
    );
    assert!(
        frames.iter().all(|frame| frame.len() <= MAX_FRAME),
        "a coalesced frame exceeded {MAX_FRAME} bytes"
    );

    manager
        .close_session(&session.session_id)
        .await
        .expect("close flood session");
}

#[tokio::test]
async fn spawn_action_returns_a_listed_session_that_frees_its_slot_on_exit() {
    let root = temp_root("action");
    let workspace = "ws-action";
    let manager = PtyManager::new(config(8, long_retention(), 32));

    let session_id = manager
        .spawn_action(action_request(workspace, &root))
        .await
        .expect("spawn printf quick action");

    let listed = manager.list_sessions(workspace).await;
    assert!(
        listed.sessions.iter().any(|s| s.session_id == session_id),
        "spawned quick action must be visible in list_sessions"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let sessions = manager.list_sessions(workspace).await;
        let info = sessions
            .sessions
            .iter()
            .find(|s| s.session_id == session_id);
        let has_running = manager
            .has_running_pty(workspace)
            .await
            .expect("has running pty");
        if info.is_some_and(|s| s.status == PtySessionStatus::Running) {
            assert!(
                has_running,
                "a running quick action must block workspace clean"
            );
        }
        if info.is_some_and(|s| s.status == PtySessionStatus::Exited) {
            assert!(!has_running, "an exited quick action must release its slot");
            break;
        }
        if Instant::now() >= deadline {
            panic!("spawned quick action did not exit within {deadline:?}");
        }
        sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(unix)]
fn process_alive(pid: i32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

// AC-001: terminating a Unix session must kill the whole child process group, not just the shell.
#[cfg(unix)]
#[tokio::test]
async fn closing_a_session_terminates_its_background_grandchild() {
    let root = temp_root("process-group");
    let workspace = "ws-process-group";
    let manager = PtyManager::new(config(8, long_retention(), 32));
    let created = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("create session with a background grandchild");
    let pid_file = root.join("grandchild.pid");
    manager
        .write_input(
            &created.session_id,
            format!("(sleep 45 & echo $! > '{}')\n", pid_file.display()).as_bytes(),
        )
        .await
        .expect("start the background grandchild");

    let pid_deadline = Instant::now() + Duration::from_secs(5);
    let pid: i32 = loop {
        if let Ok(contents) = std::fs::read_to_string(&pid_file)
            && let Ok(candidate) = contents.trim().parse::<i32>()
            && candidate > 0
        {
            break candidate;
        }
        assert!(
            Instant::now() < pid_deadline,
            "the shell must publish its grandchild pid within 5s"
        );
        sleep(Duration::from_millis(10)).await;
    };
    assert!(
        process_alive(pid),
        "grandchild {pid} must be alive before the session is closed"
    );

    manager
        .close_session(&created.session_id)
        .await
        .expect("close session");

    let exit_deadline = Instant::now() + Duration::from_secs(5);
    while process_alive(pid) {
        if Instant::now() >= exit_deadline {
            let _ = Command::new("kill")
                .arg("-9")
                .arg(pid.to_string())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            panic!("grandchild {pid} survived session close beyond the bounded wait");
        }
        sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        pty_code(manager.close_session(&created.session_id).await),
        ErrorCode::NotFound,
        "closing an already closed session stays idempotent"
    );
}

// WP-7: session identifiers carry 128 bits of randomness as 32 lowercase hex characters, never
// embedding the host pid or a predictable sequence.
#[tokio::test]
async fn session_ids_are_128_bit_random_hex() {
    let root = temp_root("random-id");
    let workspace = "ws-random-id";
    let manager = PtyManager::new(config(8, long_retention(), 32));
    let first = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("first session");
    let second = manager
        .create_session(workspace, &root, 80, 24)
        .await
        .expect("second session");
    for id in [&first.session_id, &second.session_id] {
        assert_eq!(id.len(), 32, "session id must be 32 hex characters: {id}");
        assert!(
            id.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "session id must be lowercase hex: {id}"
        );
        assert!(
            !id.starts_with("pty-"),
            "session id must not carry the legacy predictable prefix: {id}"
        );
        let pid_hex = format!("{:x}", std::process::id());
        assert!(
            !id.contains(&pid_hex),
            "session id must not embed the host pid: {id}"
        );
    }
    assert_ne!(
        first.session_id, second.session_id,
        "successive session ids must be independent random values"
    );
    manager
        .close_session(&first.session_id)
        .await
        .expect("close");
    manager
        .close_session(&second.session_id)
        .await
        .expect("close");
}

// WP-7: a workspace can neither attach to nor close another workspace's session, and the refused
// attempt leaves the owner's session alive and addressable.
#[tokio::test]
async fn cross_workspace_attach_and_close_are_refused() {
    let root = temp_root("ownership");
    let owner = "ws-owner";
    let other = "ws-other";
    let manager = PtyManager::new(config(8, long_retention(), 32));
    let session = manager
        .create_session(owner, &root, 80, 24)
        .await
        .expect("owner session");
    assert_eq!(
        manager.workspace_of(&session.session_id).await.as_deref(),
        Some(owner)
    );

    assert_eq!(
        pty_code(
            manager
                .attach_in_workspace(other, &session.session_id)
                .await
        ),
        ErrorCode::NotFound,
        "foreign workspace attach must look like an unknown session"
    );
    assert_eq!(
        pty_code(
            manager
                .close_session_in_workspace(other, &session.session_id)
                .await
        ),
        ErrorCode::NotFound,
        "foreign workspace close must be refused"
    );
    assert_eq!(
        manager.workspace_of(&session.session_id).await.as_deref(),
        Some(owner),
        "a refused foreign close must not remove or transfer the session"
    );
    let attachment = manager
        .attach_in_workspace(owner, &session.session_id)
        .await
        .expect("owner attach must succeed");
    drop(attachment);
    manager
        .close_session_in_workspace(owner, &session.session_id)
        .await
        .expect("owner close must succeed");
    assert!(manager.workspace_of(&session.session_id).await.is_none());
}
