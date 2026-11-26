//! Behavior tests for the Track A Claude CLI adapter against a real fake subprocess.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use braid_adapters::claude_cli::ClaudeCliAdapter;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, SteerInput, TurnContext};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, InteractionMode, PermissionMode, UserMessage,
};
use braid_protocol::host::ProviderHealthStatus;
use serde_json::Value;
use tokio::sync::mpsc;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_claude_cli.mjs")
}

fn ctx(dir: &Path, session: Option<&str>) -> TurnContext {
    TurnContext {
        thread_id: "thread-test".to_owned(),
        turn_id: "turn-test".to_owned(),
        provider_session_id: session.map(str::to_owned),
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "claude-fake".to_owned(),
        reasoning_effort: Some("high".to_owned()),
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.to_path_buf(),
    }
}

fn adapter(log: &Path) -> ClaudeCliAdapter {
    ClaudeCliAdapter::with_command("node", vec![fixture().to_string_lossy().into_owned()])
        .with_env("FAKE_CLAUDE_LOG", log.to_string_lossy())
}

fn log_lines(path: &Path) -> Vec<Value> {
    let content = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read log {}: {error}", path.display()));
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("bad log line {line}: {error}")))
        .collect()
}

fn argv_of(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .find_map(|entry| entry.get("argv")?.as_array())
        .map(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn has_arg(argv: &[String], arg: &str) -> bool {
    argv.iter().any(|value| value == arg)
}

fn value_after(argv: &[String], flag: &str) -> Option<String> {
    argv.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
}

async fn collect_to_completion(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
    timeout: Duration,
) -> Vec<NormalizedAgentEvent> {
    let mut events = Vec::new();
    tokio::time::timeout(timeout, async {
        loop {
            let Some(event) = rx.recv().await else { break };
            let terminal = matches!(
                &event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
                    | NormalizedAgentEvent::AuthRequired { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("turn should reach a terminal event before timeout");
    events
}

#[tokio::test]
async fn probe_health_reports_installed_authenticated_fake() {
    let dir = tempfile::tempdir().expect("tempdir");
    let health = adapter(&dir.path().join("probe.log")).probe_health().await;
    assert_eq!(
        health.status,
        ProviderHealthStatus::Ready,
        "detail={:?}",
        health.detail
    );
    let detail = health.detail.unwrap_or_default().to_lowercase();
    assert!(
        detail.contains("2.1.0") || detail.contains("auth") || detail.contains("loggedin"),
        "probe detail should reflect version/auth: {detail}"
    );
}

#[tokio::test]
async fn start_turn_spawns_stream_json_with_required_flags_and_isolated_config_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_dir = dir.path().join("claude-config");
    std::fs::create_dir_all(&config_dir).expect("config dir");
    let log = dir.path().join("start.log");

    let host_config_before = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let cli = adapter(&log).with_env("CLAUDE_CONFIG_DIR", config_dir.to_string_lossy());
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start turn");
    assert_eq!(handle.thread_id, "thread-test");

    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some(id)
            } if !id.is_empty()
        )),
        "TurnStarted with session id missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text } if text.contains("hello from claude fake")
        )),
        "fake text missing: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "TurnCompleted missing: {events:?}"
    );

    let lines = log_lines(&log);
    let argv = argv_of(&lines);
    for flag in [
        "-p",
        "--output-format",
        "stream-json",
        "--input-format",
        "--verbose",
        "--permission-prompt-tool",
        "stdio",
    ] {
        assert!(has_arg(&argv, flag), "missing {flag} in argv {argv:?}");
    }
    let child_config = lines
        .iter()
        .find_map(|entry| entry.get("config_dir"))
        .and_then(Value::as_str)
        .expect("child config dir logged");
    assert_eq!(child_config, config_dir.to_string_lossy().as_ref());
    assert_eq!(
        std::env::var("CLAUDE_CONFIG_DIR").ok(),
        host_config_before,
        "host process env was mutated"
    );
}

#[tokio::test]
async fn modes_map_orthogonally_in_argv() {
    let plan_dir = tempfile::tempdir().expect("tempdir");
    let plan_log = plan_dir.path().join("plan.log");
    let mut plan_ctx = ctx(plan_dir.path(), None);
    plan_ctx.permission_mode = PermissionMode::Supervised;
    plan_ctx.interaction_mode = InteractionMode::Plan;
    let (tx, mut rx) = mpsc::channel(64);
    adapter(&plan_log)
        .start_turn(plan_ctx, tx)
        .await
        .expect("start plan turn");
    let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let plan_argv = argv_of(&log_lines(&plan_log));
    assert!(
        has_arg(&plan_argv, "--permission-mode") && has_arg(&plan_argv, "plan"),
        "plan mode not mapped: {plan_argv:?}"
    );
    assert!(
        !has_arg(&plan_argv, "--dangerously-skip-permissions"),
        "supervised turn bypassed permissions: {plan_argv:?}"
    );

    let full_dir = tempfile::tempdir().expect("tempdir");
    let full_log = full_dir.path().join("full.log");
    let mut full_ctx = ctx(full_dir.path(), None);
    full_ctx.permission_mode = PermissionMode::FullAccess;
    full_ctx.interaction_mode = InteractionMode::Normal;
    let (tx, mut rx) = mpsc::channel(64);
    adapter(&full_log)
        .start_turn(full_ctx, tx)
        .await
        .expect("start full-access turn");
    let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let full_argv = argv_of(&log_lines(&full_log));
    assert!(
        has_arg(&full_argv, "--dangerously-skip-permissions"),
        "full access not mapped: {full_argv:?}"
    );
    assert!(
        !has_arg(&full_argv, "plan"),
        "normal mode still planned: {full_argv:?}"
    );
}

#[tokio::test]
async fn supervised_turn_requests_host_permission_prompts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("supervised.log");
    let (tx, mut rx) = mpsc::channel(64);
    adapter(&log)
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start supervised turn");
    let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let argv = argv_of(&log_lines(&log));
    for flag in [
        "--permission-mode",
        "manual",
        "--permission-prompts",
        "host",
        "--permission-prompt-tool",
        "stdio",
    ] {
        assert!(
            has_arg(&argv, flag),
            "supervised argv missing {flag}: {argv:?}"
        );
    }
    assert!(
        !has_arg(&argv, "--dangerously-skip-permissions"),
        "supervised turn bypassed permissions: {argv:?}"
    );

    let full_dir = tempfile::tempdir().expect("tempdir");
    let full_log = full_dir.path().join("full.log");
    let mut full_ctx = ctx(full_dir.path(), None);
    full_ctx.permission_mode = PermissionMode::FullAccess;
    let (tx, mut rx) = mpsc::channel(64);
    adapter(&full_log)
        .start_turn(full_ctx, tx)
        .await
        .expect("start full-access turn");
    let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let full_argv = argv_of(&log_lines(&full_log));
    assert!(
        has_arg(&full_argv, "--dangerously-skip-permissions"),
        "full access not mapped: {full_argv:?}"
    );
    assert!(
        !has_arg(&full_argv, "manual") && !has_arg(&full_argv, "--permission-prompts"),
        "full access must not request manual host prompts: {full_argv:?}"
    );
}

#[tokio::test]
async fn session_id_resume_uses_resume_flag() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("resume.log");
    let (tx, mut rx) = mpsc::channel(64);
    adapter(&log)
        .start_turn(ctx(dir.path(), Some("session-existing")), tx)
        .await
        .expect("start resume turn");
    let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let argv = argv_of(&log_lines(&log));
    assert_eq!(
        value_after(&argv, "--resume").as_deref(),
        Some("session-existing"),
        "resume flag missing: {argv:?}"
    );
}

#[tokio::test]
async fn supervised_control_request_round_trip_and_watchdog_pause() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("approval.log");
    let cli = adapter(&log)
        .with_env("FAKE_CLAUDE_APPROVAL", "1")
        .with_streaming_timeout(Duration::from_millis(150));
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start approval turn");

    let mut approval = None;
    tokio::time::timeout(Duration::from_secs(5), async {
        while approval.is_none() {
            match rx.recv().await {
                Some(event @ NormalizedAgentEvent::ApprovalRequested { .. }) => approval = Some(event),
                Some(_) => {}
                None => panic!("event stream closed before approval"),
            }
        }
    })
    .await
    .expect("approval request should arrive");
    match approval.expect("approval captured") {
        NormalizedAgentEvent::ApprovalRequested {
            request_id,
            kind,
            request,
        } => {
            assert_eq!(request_id, "req-1");
            assert_eq!(kind, ApprovalKind::ToolApproval);
            assert_eq!(request.tool_name.as_deref(), Some("Bash"));
            assert_eq!(request.command.as_deref(), Some("ls"));
        }
        other => panic!("expected ApprovalRequested, got {other:?}"),
    }

    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut during_wait = Vec::new();
    while let Ok(event) = rx.try_recv() {
        during_wait.push(event);
    }
    assert!(
        !during_wait.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnFailed { .. } | NormalizedAgentEvent::AuthRequired { .. }
        )),
        "watchdog fired while awaiting approval: {during_wait:?}"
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
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn did not complete after approval: {events:?}"
    );
    let response = log_lines(&log)
        .into_iter()
        .find(|entry| entry.get("type").and_then(Value::as_str) == Some("control_response"))
        .expect("control_response should be logged");
    let response_text = response.to_string().to_lowercase();
    assert!(
        response_text.contains("allow") || response_text.contains("approv"),
        "control_response did not allow req-1: {response}"
    );
}

#[tokio::test]
async fn steer_injects_a_second_user_frame_and_streams_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("steer.log");
    let cli = adapter(&log);
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start steer turn");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnStarted { .. }) => break,
                Some(_) => {}
                None => panic!("stream closed before TurnStarted"),
            }
        }
    })
    .await
    .expect("TurnStarted should arrive");

    let ack = cli
        .steer_turn(
            &handle,
            SteerInput {
                text: "adjust".to_owned(),
                ..Default::default()
            },
        )
        .await
        .expect("steer turn");
    assert!(ack.accepted, "steer should be accepted");

    let mut saw_steered = false;
    let mut completions = 0;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(saw_steered && completions >= 1) {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TextDelta { text }) if text.contains("adjust") => {
                    saw_steered = true;
                }
                Some(NormalizedAgentEvent::TurnCompleted { .. }) => completions += 1,
                Some(_) => {}
                None => break,
            }
        }
    })
    .await
    .expect("steered text and completion should arrive");
    assert!(
        saw_steered && completions >= 1,
        "steered text={saw_steered}, completions={completions}"
    );
}

#[tokio::test]
async fn auth_required_from_result_error_maps_to_auth_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("auth.log");
    let cli = adapter(&log).with_env("FAKE_CLAUDE_AUTH_ERROR", "1");
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start auth turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let message = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::AuthRequired { message } => Some(message.as_str()),
            _ => None,
        })
        .expect("AuthRequired event missing");
    let lower = message.to_lowercase();
    assert!(
        lower.contains("login") || lower.contains("api key"),
        "auth message should be actionable: {message}"
    );
}

#[cfg(unix)]
fn process_alive(pid: &str) -> bool {
    Command::new("ps")
        .args(["-p", pid])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_terminates_the_process_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("cancel.log");
    let child_pid_file = dir.path().join("child.pid");
    let cli = adapter(&log)
        .with_env("FAKE_CLAUDE_CHILD", "1")
        .with_env("FAKE_CLAUDE_CHILD_PID_FILE", child_pid_file.to_string_lossy());
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start cancel turn");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if child_pid_file.exists()
                && log_lines(&log).iter().any(|entry| entry.get("pid").is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("fixture should log its pid and spawn the child");

    let adapter_pid = log_lines(&log)
        .iter()
        .find_map(|entry| entry.get("pid").and_then(Value::as_u64))
        .expect("adapter pid logged")
        .to_string();
    let child_pid = std::fs::read_to_string(&child_pid_file)
        .expect("child pid file")
        .trim()
        .to_owned();
    assert!(process_alive(&adapter_pid), "adapter pid should be alive");
    assert!(process_alive(&child_pid), "child pid should be alive");

    while rx.try_recv().is_ok() {}
    cli.cancel(&handle).await.expect("cancel turn");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !process_alive(&adapter_pid) && !process_alive(&child_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("adapter and child processes should exit within 5s");

    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(event, NormalizedAgentEvent::TurnCompleted { .. }),
            "turn completed after cancel: {event:?}"
        );
    }
}
