//! Behavior tests for the optional Claude SDK bridge adapter and registry gating.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use braid_adapters::bridge::ClaudeSdkBridgeAdapter;
use braid_adapters::registry::AdapterRegistry;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, TurnContext, UserInputAnswers};
use braid_core::testing::MockProvider;
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, BackgroundTaskStatus,
    BackgroundTaskSummary, InteractionMode, PermissionMode, SubagentItemKind, SubagentStatus,
    ToolCallStatus, UserMessage,
};
use braid_protocol::host::ProviderCapabilities;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_sdk_bridge.mjs")
}

#[cfg(unix)]
fn bridge_adapter(log: &Path, exit_marker: &Path) -> ClaudeSdkBridgeAdapter {
    ClaudeSdkBridgeAdapter::with_command(
        "node",
        vec![
            fixture().to_string_lossy().into_owned(),
            "--log".to_owned(),
            log.to_string_lossy().into_owned(),
            "--exit-marker".to_owned(),
            exit_marker.to_string_lossy().into_owned(),
        ],
    )
}

fn ctx(cwd: &Path, turn_id: &str, env: Vec<(String, String)>) -> TurnContext {
    TurnContext {
        thread_id: "thread-bridge".to_owned(),
        turn_id: turn_id.to_owned(),
        provider_session_id: Some("session-bridge".to_owned()),
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "claude-fake".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: cwd.to_path_buf(),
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

#[cfg(unix)]
fn log_lines(path: &Path) -> Vec<Value> {
    let content = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read log {}: {error}", path.display()));
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("bad log line {line}: {error}"))
        })
        .collect()
}

#[cfg(unix)]
fn start_params<'a>(lines: &'a [Value], turn_id: &str) -> &'a Value {
    lines
        .iter()
        .find(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("turn.start")
                && entry.pointer("/params/turn_id").and_then(Value::as_str) == Some(turn_id)
        })
        .unwrap_or_else(|| panic!("no turn.start params for {turn_id}: {lines:?}"))
}

#[cfg(unix)]
fn has_string_value(value: &Value, needle: &str) -> bool {
    match value {
        Value::String(text) => text == needle,
        Value::Array(items) => items.iter().any(|item| has_string_value(item, needle)),
        Value::Object(map) => map.values().any(|child| has_string_value(child, needle)),
        _ => false,
    }
}

#[cfg(unix)]
fn env_has(env: Option<&Value>, key: &str, expected: &str) -> bool {
    match env {
        Some(Value::Object(map)) => map.get(key).and_then(Value::as_str) == Some(expected),
        Some(Value::Array(items)) => items.iter().any(|item| match item {
            Value::Array(pair) => {
                pair.first().and_then(Value::as_str) == Some(key)
                    && pair.get(1).and_then(Value::as_str) == Some(expected)
            }
            Value::Object(map) => {
                map.get("key")
                    .or_else(|| map.get("name"))
                    .and_then(Value::as_str)
                    == Some(key)
                    && map.get("value").and_then(Value::as_str) == Some(expected)
            }
            _ => false,
        }),
        _ => false,
    }
}

#[cfg(unix)]
async fn next_event(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
    label: &str,
) -> NormalizedAgentEvent {
    match timeout(EVENT_TIMEOUT, rx.recv()).await {
        Ok(Some(event)) => event,
        Ok(None) => panic!("{label} stream ended early"),
        Err(_) => panic!("{label} timed out waiting for an event"),
    }
}

#[cfg(unix)]
async fn next_approval(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
    label: &str,
) -> (String, ApprovalKind, ApprovalRequest) {
    match timeout(EVENT_TIMEOUT, async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested {
                    request_id,
                    kind,
                    request,
                }) => break (request_id, kind, request),
                Some(_) => {}
                None => panic!("{label} stream ended before an approval was requested"),
            }
        }
    })
    .await
    {
        Ok(value) => value,
        Err(_) => panic!("{label} timed out waiting for ApprovalRequested"),
    }
}

#[cfg(unix)]
async fn next_failure(rx: &mut mpsc::Receiver<NormalizedAgentEvent>, label: &str) -> String {
    match timeout(EVENT_TIMEOUT, async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnFailed { error_code, .. }) => break error_code,
                Some(_) => {}
                None => panic!("{label} stream ended before a failure was reported"),
            }
        }
    })
    .await
    {
        Ok(code) => code,
        Err(_) => panic!("{label} timed out waiting for TurnFailed"),
    }
}

#[cfg(unix)]
async fn drain_to_completion(rx: &mut mpsc::Receiver<NormalizedAgentEvent>, label: &str) {
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            panic!("{label} did not complete in time");
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(NormalizedAgentEvent::TurnCompleted { .. })) => return,
            Ok(Some(NormalizedAgentEvent::TurnFailed { message, .. })) => {
                panic!("{label} failed: {message}")
            }
            Ok(Some(_)) => {}
            Ok(None) => panic!("{label} stream ended without TurnCompleted"),
            Err(_) => panic!("{label} did not complete in time"),
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ask_user_question_round_trips_ordered_answers_to_the_sidecar() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("question.log");
    let exit_marker = dir.path().join("question.exit");
    let adapter = bridge_adapter(&log, &exit_marker);
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx(dir.path(), "turn-question-1", Vec::new()), tx)
        .await
        .expect("start question turn");

    let (request_id, kind, request) = next_approval(&mut rx, "question").await;
    assert_eq!(request_id, "perm-q");
    assert_eq!(kind, ApprovalKind::UserInputQuestion);
    assert_eq!(request.tool_name.as_deref(), Some("AskUserQuestion"));
    assert_eq!(
        request.payload["questions"][0]["question"],
        serde_json::json!("Which scope should this use?")
    );

    adapter
        .respond_user_input(
            &handle,
            "perm-q",
            UserInputAnswers {
                answers: vec!["Both".into(), "release".into()],
                groups: vec![vec!["Both".into(), "One".into()], vec!["release".into()]],
            },
        )
        .await
        .expect("respond_user_input should succeed");
    drain_to_completion(&mut rx, "question").await;

    let lines = log_lines(&log);
    let response = lines
        .iter()
        .find(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("permission.respond")
                && entry.pointer("/params/request_id").and_then(Value::as_str) == Some("perm-q")
        })
        .unwrap_or_else(|| panic!("permission.respond should be logged: {lines:?}"));
    assert_eq!(
        response.get("params"),
        Some(&serde_json::json!({
            "turn_id": "turn-question-1",
            "request_id": "perm-q",
            "behavior": "allow",
            "answers": [["Both", "One"], ["release"]],
        })),
        "ordered answers must reach the sidecar: {response}"
    );
    let _ = (handle, exit_marker);
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_runs_concurrent_turns_and_cancels_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a_dir = dir.path().join("a");
    let b_dir = dir.path().join("b");
    std::fs::create_dir_all(&a_dir).expect("a cwd");
    std::fs::create_dir_all(&b_dir).expect("b cwd");
    let log = dir.path().join("bridge.log");
    let marker = dir.path().join("exit.marker");
    let adapter = bridge_adapter(&log, &marker);
    assert_eq!(adapter.provider_id(), "claude_sdk");

    let (tx_a, mut rx_a) = mpsc::channel(32);
    let (tx_b, mut rx_b) = mpsc::channel(32);
    let handle_a = adapter
        .start_turn(
            ctx(
                &a_dir,
                "turn-a",
                vec![("CLAUDE_CONFIG_DIR".to_owned(), "/a".to_owned())],
            ),
            tx_a,
        )
        .await
        .expect("start turn A");
    let _handle_b = adapter
        .start_turn(
            ctx(
                &b_dir,
                "turn-b",
                vec![("CLAUDE_CONFIG_DIR".to_owned(), "/b".to_owned())],
            ),
            tx_b,
        )
        .await
        .expect("start turn B");

    assert!(matches!(
        next_event(&mut rx_a, "A").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        next_event(&mut rx_b, "B").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));

    adapter.cancel(&handle_a).await.expect("cancel turn A");

    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            panic!("A stream did not close after cancel");
        }
        match timeout(remaining, rx_a.recv()).await {
            Ok(Some(NormalizedAgentEvent::TurnCompleted { .. })) => {
                panic!("A completed after cancel")
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => panic!("A stream did not close after cancel"),
        }
    }

    assert_eq!(
        next_event(&mut rx_b, "B").await,
        NormalizedAgentEvent::TextDelta {
            text: "B done".to_owned(),
            segment_id: None,
        }
    );
    assert!(matches!(
        next_event(&mut rx_b, "B").await,
        NormalizedAgentEvent::TurnCompleted { .. }
    ));

    let lines = log_lines(&log);
    assert_eq!(
        lines
            .iter()
            .filter(|entry| entry.get("event").and_then(Value::as_str) == Some("sidecar_start"))
            .count(),
        1,
        "expected one shared sidecar: {lines:?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|entry| entry.get("event").and_then(Value::as_str) == Some("turn.start"))
            .count(),
        2,
        "expected two starts: {lines:?}"
    );
    let a = start_params(&lines, "turn-a");
    let b = start_params(&lines, "turn-b");
    assert_eq!(
        a.pointer("/params/cwd").and_then(Value::as_str),
        a_dir.to_str()
    );
    assert_eq!(
        b.pointer("/params/cwd").and_then(Value::as_str),
        b_dir.to_str()
    );
    assert!(
        env_has(a.pointer("/params/env"), "CLAUDE_CONFIG_DIR", "/a"),
        "A env: {a:?}"
    );
    assert!(
        env_has(b.pointer("/params/env"), "CLAUDE_CONFIG_DIR", "/b"),
        "B env: {b:?}"
    );
    assert!(
        lines.iter().any(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("turn.cancel")
                && entry
                    .pointer("/params")
                    .map(|params| has_string_value(params, "turn-a"))
                    .unwrap_or(false)
        }),
        "no cancel for A: {lines:?}"
    );
}

/// True when any object key in `value` names a hook configuration field.
#[cfg(unix)]
fn has_hook_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(key, child)| key.to_ascii_lowercase().contains("hook") || has_hook_key(child)),
        Value::Array(items) => items.iter().any(has_hook_key),
        _ => false,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn turn_start_params_never_carry_provider_hook_configuration() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("hook-boundary.log");
    let exit_marker = dir.path().join("hook-boundary.exit");
    let adapter = bridge_adapter(&log, &exit_marker);
    let (tx, mut rx) = mpsc::channel(32);
    let _handle = adapter
        .start_turn(ctx(dir.path(), "turn-hook-bound", Vec::new()), tx)
        .await
        .expect("start hook boundary turn");
    drain_to_completion(&mut rx, "hook-bound").await;

    let lines = log_lines(&log);
    let params = start_params(&lines, "turn-hook-bound");
    assert!(
        params.pointer("/params/hooks").is_none(),
        "turn.start must never carry provider hooks: {params:?}"
    );
    assert!(
        !has_hook_key(params),
        "no hook configuration key may reach the sidecar: {params:?}"
    );
    let requests: Vec<&Value> = lines
        .iter()
        .filter(|entry| entry.get("event").and_then(Value::as_str) == Some("request"))
        .collect();
    assert!(
        requests.iter().all(|entry| !has_hook_key(entry)),
        "no request frame may configure provider hooks: {requests:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_forwards_host_cli_and_bundled_flag() {
    let dir = tempfile::tempdir().expect("tempdir");
    let host_log = dir.path().join("host.log");
    let host = bridge_adapter(&host_log, &dir.path().join("host.exit"))
        .with_bundled_cli(false)
        .with_claude_path(Some(PathBuf::from("/usr/local/bin/claude")));
    let (tx_host, mut rx_host) = mpsc::channel(32);
    let _host_handle = host
        .start_turn(ctx(dir.path(), "turn-host", Vec::new()), tx_host)
        .await
        .expect("start host-cli turn");
    drain_to_completion(&mut rx_host, "host-cli").await;

    let bundled_log = dir.path().join("bundled.log");
    let bundled =
        bridge_adapter(&bundled_log, &dir.path().join("bundled.exit")).with_bundled_cli(true);
    let (tx_bundled, mut rx_bundled) = mpsc::channel(32);
    let _bundled_handle = bundled
        .start_turn(ctx(dir.path(), "turn-bundled", Vec::new()), tx_bundled)
        .await
        .expect("start bundled turn");
    drain_to_completion(&mut rx_bundled, "bundled").await;

    let host_lines = log_lines(&host_log);
    let host_params = start_params(&host_lines, "turn-host");
    assert_eq!(
        host_params
            .pointer("/params/use_bundled_cli")
            .and_then(Value::as_bool),
        Some(false),
        "host params: {host_params:?}"
    );
    assert_eq!(
        host_params
            .pointer("/params/claude_path")
            .and_then(Value::as_str),
        Some("/usr/local/bin/claude"),
        "host params: {host_params:?}"
    );

    let bundled_lines = log_lines(&bundled_log);
    let bundled_params = start_params(&bundled_lines, "turn-bundled");
    assert_eq!(
        bundled_params
            .pointer("/params/use_bundled_cli")
            .and_then(Value::as_bool),
        Some(true),
        "bundled params: {bundled_params:?}"
    );
    let path = bundled_params.pointer("/params/claude_path");
    assert!(
        path.is_none()
            || matches!(path, Some(Value::Null))
            || matches!(path, Some(Value::String(text)) if text.is_empty()),
        "bundled turn must not carry a usable claude_path: {bundled_params:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_close_session_is_per_session_and_idle_reaper_stops_shared_sidecar() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("close.log");
    let marker = dir.path().join("close.exit");
    let adapter = bridge_adapter(&log, &marker).with_idle_reap_secs(Duration::from_millis(100));

    let mut ctx_a = ctx(dir.path(), "turn-stall-a", Vec::new());
    ctx_a.provider_session_id = Some("session-a".to_owned());
    let (tx_a, mut rx_a) = mpsc::channel(32);
    let _handle_a = adapter.start_turn(ctx_a, tx_a).await.expect("start turn A");
    assert!(matches!(
        next_event(&mut rx_a, "A").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));

    let mut ctx_b = ctx(dir.path(), "turn-stall-b", Vec::new());
    ctx_b.provider_session_id = Some("session-b".to_owned());
    let (tx_b, mut rx_b) = mpsc::channel(32);
    let _handle_b = adapter.start_turn(ctx_b, tx_b).await.expect("start turn B");
    assert!(matches!(
        next_event(&mut rx_b, "B").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));

    adapter
        .close_session("session-a")
        .await
        .expect("close session A");
    timeout(EVENT_TIMEOUT, async {
        while rx_a.recv().await.is_some() {}
    })
    .await
    .expect("closing session A must end its turn stream");
    assert!(
        !marker.exists(),
        "closing one session must not terminate the shared sidecar"
    );
    assert!(
        timeout(Duration::from_millis(100), rx_b.recv())
            .await
            .is_err(),
        "session B's active turn must stay alive when session A closes"
    );
    adapter.reap_idle_processes().await;
    assert!(
        !marker.exists(),
        "the idle reaper must not stop a sidecar with an active turn"
    );

    adapter
        .close_session("session-b")
        .await
        .expect("close session B");
    timeout(EVENT_TIMEOUT, async {
        while rx_b.recv().await.is_some() {}
    })
    .await
    .expect("closing session B must end its turn stream");
    assert!(
        !marker.exists(),
        "close_session must leave the sidecar to the idle reaper"
    );

    timeout(Duration::from_secs(3), async {
        loop {
            if marker.exists() {
                break;
            }
            adapter.reap_idle_processes().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the idle reaper must stop the unused sidecar within the bound");

    let lines = log_lines(&log);
    assert_eq!(
        lines
            .iter()
            .filter(|entry| entry.get("event").and_then(Value::as_str) == Some("sidecar_start"))
            .count(),
        1,
        "both sessions must share one sidecar: {lines:?}"
    );
}

#[tokio::test]
async fn registry_registers_claude_sdk_only_when_enabled_and_installed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let executable = dir.path().join("sdk-bridge");
    std::fs::write(&executable, b"fake sdk bridge\n").expect("executable fixture");
    let capabilities = ProviderCapabilities::default();
    let codex: Arc<dyn ProviderAdapter> =
        Arc::new(MockProvider::new("codex", capabilities.clone()));
    let claude: Arc<dyn ProviderAdapter> = Arc::new(MockProvider::new("claude", capabilities));
    let registry = |enabled: bool, executable: Option<PathBuf>| {
        AdapterRegistry::with_providers(vec![codex.clone(), claude.clone()])
            .with_sdk_bridge(enabled, executable)
    };

    let disabled = registry(false, Some(executable.clone())).discover().await;
    assert!(disabled.iter().any(|p| p.provider_id == "claude"));
    assert!(!disabled.iter().any(|p| p.provider_id == "claude_sdk"));

    let missing = registry(true, Some(dir.path().join("absent-bridge")))
        .discover()
        .await;
    assert!(missing.iter().any(|p| p.provider_id == "claude"));
    assert!(!missing.iter().any(|p| p.provider_id == "claude_sdk"));

    let enabled = registry(true, Some(executable)).discover().await;
    assert!(enabled.iter().any(|p| p.provider_id == "claude"));
    let sdk = enabled
        .iter()
        .find(|p| p.provider_id == "claude_sdk")
        .expect("claude_sdk registered when enabled and installed");
    assert_eq!(sdk.display_name, "Claude Code (SDK Bridge)");
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_permission_round_trip_logs_allow_and_deny() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("permission.log");
    let marker = dir.path().join("permission.exit");
    let adapter = bridge_adapter(&log, &marker);

    let (tx, mut rx) = mpsc::channel(32);
    let allow_handle = adapter
        .start_turn(ctx(dir.path(), "turn-perm-allow", Vec::new()), tx)
        .await
        .expect("start allow permission turn");
    let (request_id, kind, request) = next_approval(&mut rx, "allow").await;
    assert_eq!(request_id, "perm-1");
    assert_eq!(kind, ApprovalKind::ToolApproval);
    assert_eq!(request.tool_name.as_deref(), Some("bash"));
    assert_eq!(request.command.as_deref(), Some("ls"));
    adapter
        .respond_approval(
            &allow_handle,
            "perm-1",
            ApprovalDecision {
                outcome: ApprovalOutcome::Approved,
                ..Default::default()
            },
        )
        .await
        .expect("respond approval with allow");
    drain_to_completion(&mut rx, "allow").await;

    let (tx2, mut rx2) = mpsc::channel(32);
    let deny_handle = adapter
        .start_turn(ctx(dir.path(), "turn-perm-deny", Vec::new()), tx2)
        .await
        .expect("start deny permission turn");
    let (request_id, _, _) = next_approval(&mut rx2, "deny").await;
    assert_eq!(request_id, "perm-1");
    adapter
        .respond_approval(
            &deny_handle,
            "perm-1",
            ApprovalDecision {
                outcome: ApprovalOutcome::Denied,
                ..Default::default()
            },
        )
        .await
        .expect("respond approval with deny");
    assert_eq!(
        next_failure(&mut rx2, "deny").await,
        "permission_denied",
        "a reply without behavior=allow must fail the turn"
    );

    let lines = log_lines(&log);
    let behavior_for = |turn_id: &str| -> Option<&str> {
        lines.iter().find_map(|entry| {
            if entry.get("event").and_then(Value::as_str) == Some("permission.respond")
                && entry.pointer("/params/turn_id").and_then(Value::as_str) == Some(turn_id)
            {
                entry.pointer("/params/behavior").and_then(Value::as_str)
            } else {
                None
            }
        })
    };
    let has_decision = |turn_id: &str| -> bool {
        lines.iter().any(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("permission.respond")
                && entry.pointer("/params/turn_id").and_then(Value::as_str) == Some(turn_id)
                && entry.pointer("/params/decision").is_some()
        })
    };
    assert_eq!(behavior_for("turn-perm-allow"), Some("allow"));
    assert_eq!(behavior_for("turn-perm-deny"), Some("deny"));
    assert!(
        !has_decision("turn-perm-allow") && !has_decision("turn-perm-deny"),
        "the permission seam must send behavior, not decision: {lines:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_stalled_turn_fails_and_cancels_without_terminating_shared_sidecar() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("watchdog.log");
    let marker = dir.path().join("watchdog.exit");
    let adapter = bridge_adapter(&log, &marker).with_watchdog_timeouts(
        Duration::from_millis(200),
        Duration::from_secs(2),
        Duration::from_secs(2),
    );

    let (tx, mut rx) = mpsc::channel(32);
    let _handle = adapter
        .start_turn(ctx(dir.path(), "turn-stall", Vec::new()), tx)
        .await
        .expect("start stalled sidecar turn");
    let error_code = timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnFailed { error_code, .. }) => break error_code,
                Some(_) => {}
                None => panic!("stalled sidecar turn stream ended before a failure event"),
            }
        }
    })
    .await
    .expect("sidecar watchdog should fail the stalled turn within the bound");
    assert_eq!(error_code, "streaming_timeout", "unexpected failure code");
    assert!(
        !marker.exists(),
        "watchdog must not terminate the shared sidecar"
    );

    let (tx2, mut rx2) = mpsc::channel(32);
    let _handle2 = adapter
        .start_turn(ctx(dir.path(), "turn-ok", Vec::new()), tx2)
        .await
        .expect("second turn should run on the same sidecar");
    drain_to_completion(&mut rx2, "second").await;

    let lines = log_lines(&log);
    assert_eq!(
        lines
            .iter()
            .filter(|entry| entry.get("event").and_then(Value::as_str) == Some("sidecar_start"))
            .count(),
        1,
        "watchdog must keep one shared sidecar: {lines:?}"
    );
    assert!(
        lines.iter().any(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("turn.cancel")
                && entry
                    .pointer("/params")
                    .map(|params| has_string_value(params, "turn-stall"))
                    .unwrap_or(false)
        }),
        "watchdog should send turn.cancel for the stalled turn: {lines:?}"
    );
    assert!(
        !marker.exists(),
        "second turn should not require a fresh sidecar"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_sidecar_exit_during_pending_approval_closes_turn_stream() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("exit-perm.log");
    let marker = dir.path().join("exit-perm.exit");
    let adapter = bridge_adapter(&log, &marker).with_watchdog_timeouts(
        Duration::from_secs(2),
        Duration::from_secs(5),
        Duration::from_secs(5),
    );

    let (tx, mut rx) = mpsc::channel(32);
    let _handle = adapter
        .start_turn(ctx(dir.path(), "turn-perm-exit", Vec::new()), tx)
        .await
        .expect("start turn whose sidecar exits during approval");
    let (request_id, _, _) = next_approval(&mut rx, "exit during approval").await;
    assert_eq!(request_id, "perm-1");

    timeout(Duration::from_secs(3), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("sidecar should exit while the approval is still pending");

    timeout(Duration::from_secs(2), async {
        while rx.recv().await.is_some() {}
    })
    .await
    .expect("turn stream must close when its sidecar exits during a pending approval");
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_failed_approval_reply_resumes_watchdog_and_fails_turn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("failed-reply.log");
    let marker = dir.path().join("failed-reply.exit");
    let adapter = bridge_adapter(&log, &marker).with_watchdog_timeouts(
        Duration::from_millis(200),
        Duration::from_secs(2),
        Duration::from_secs(2),
    );

    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx(dir.path(), "turn-perm-exit", Vec::new()), tx)
        .await
        .expect("start turn with a short watchdog");
    let (request_id, _, _) = next_approval(&mut rx, "failed reply").await;
    assert_eq!(request_id, "perm-1");
    timeout(Duration::from_secs(3), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("sidecar should have exited before the reply is sent");

    // The sidecar is gone, so this reply cannot reach a waiting query and the stream stays silent.
    let _reply = adapter
        .respond_approval(
            &handle,
            "perm-1",
            ApprovalDecision {
                outcome: ApprovalOutcome::Approved,
                ..Default::default()
            },
        )
        .await;

    let ended = timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnFailed { .. }) | None => break true,
                Some(_) => {}
            }
        }
    })
    .await
    .expect("a failed approval reply must end the turn instead of waiting forever");
    assert!(ended);
}

// AC-003 / clarification: the Rust bridge adapter maps tool.started and tool.completed
// sidecar events into NormalizedAgentEvent with the enriched fields.
#[cfg(unix)]
#[tokio::test]
async fn bridge_maps_tool_started_and_completed_events() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("tool-bridge.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ createInterface }} from "node:readline";
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  if (msg.method !== "turn.start") return;
  const turnId = msg.params.turn_id;
  emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
  emit({{ jsonrpc:"2.0", method:"tool.started", params:{{ turn_id: turnId, tool_call_id:"toolu-cmd", name:"Bash", input:{{ command:"cargo test" }}, category:"command", title:"cargo test" }} }});
  emit({{ jsonrpc:"2.0", method:"tool.completed", params:{{ turn_id: turnId, tool_call_id:"toolu-cmd", status:"completed", output_preview:"ok\n", exit_code:0, metadata:{{ files:[] }} }} }});
  emit({{ jsonrpc:"2.0", method:"tool.started", params:{{ turn_id: turnId, tool_call_id:"toolu-skill", name:"Skill", input:{{ skill:"planning", args:"build" }}, category:"skill" }} }});
  emit({{ jsonrpc:"2.0", method:"tool.completed", params:{{ turn_id: turnId, tool_call_id:"toolu-skill", status:"completed", output_preview:"done", metadata:{{ skill:{{ name:"planning", arguments:"build" }} }} }} }});
  emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId }} }});
}});"#
    )
    .expect("write script");

    let adapter =
        ClaudeSdkBridgeAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(32);
    adapter
        .start_turn(ctx(dir.path(), "turn-tools", Vec::new()), tx)
        .await
        .expect("start turn");

    let mut events = Vec::new();
    timeout(Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            let terminal = matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("terminal event");

    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            NormalizedAgentEvent::ToolStarted {
                tool_call_id,
                name,
                input,
                ..
            } => Some((tool_call_id.as_str(), name.as_str(), input.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 2);
    assert_eq!(started[0].0, "toolu-cmd");
    assert_eq!(started[0].1, "Bash");
    assert_eq!(started[0].2["command"], serde_json::json!("cargo test"));
    assert_eq!(started[1].1, "Skill");

    let completed: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                status,
                output_preview,
                exit_code,
                metadata,
                ..
            } => Some((
                tool_call_id.clone(),
                *status,
                output_preview.clone(),
                *exit_code,
                metadata.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[0].0, "toolu-cmd");
    assert!(matches!(completed[0].1, ToolCallStatus::Completed));
    assert_eq!(completed[0].3, Some(0));
    assert!(completed[0].4.is_some(), "metadata should be carried");
    assert_eq!(completed[1].0, "toolu-skill");
    let skill_meta = completed[1].4.as_ref().expect("skill metadata");
    let skill = skill_meta.skill.as_ref().expect("skill field");
    assert_eq!(skill.name, "planning");
    assert_eq!(skill.arguments.as_deref(), Some("build"));
}

// REQ-016 / AC-022: the sidecar forwards a native child run as `subagent.*` notifications carrying
// the launching tool id, and the adapter maps them to the parent-stream subagent projection.
#[cfg(unix)]
#[tokio::test]
async fn bridge_maps_child_text_reasoning_and_tool_notifications() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("child-bridge.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ createInterface }} from "node:readline";
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  if (msg.method !== "turn.start") return;
  const turnId = msg.params.turn_id;
  emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
  emit({{ jsonrpc:"2.0", method:"subagent.started", params:{{
    turn_id: turnId,
    subagent_id: "child-1",
    parent_tool_use_id: "toolu-task-1",
    title: "Explore the adapter tests",
    prompt: "Inspect the adapter tests",
    capabilities: {{ native_child_events: true }},
  }} }});
  emit({{ jsonrpc:"2.0", method:"subagent.delta", params:{{
    turn_id: turnId, subagent_id: "child-1", kind: "reasoning", text: "child reasoning",
  }} }});
  emit({{ jsonrpc:"2.0", method:"subagent.delta", params:{{
    turn_id: turnId, subagent_id: "child-1", kind: "message", text: "child answer",
  }} }});
  emit({{ jsonrpc:"2.0", method:"subagent.delta", params:{{
    turn_id: turnId, subagent_id: "child-1", kind: "tool", text: "Bash ls",
  }} }});
  emit({{ jsonrpc:"2.0", method:"subagent.completed", params:{{
    turn_id: turnId, subagent_id: "child-1", status: "completed", result_preview: "child finished",
  }} }});
  emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId }} }});
}});"#
    )
    .expect("write script");

    let adapter =
        ClaudeSdkBridgeAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(32);
    adapter
        .start_turn(ctx(dir.path(), "turn-child", Vec::new()), tx)
        .await
        .expect("start turn");

    let mut events = Vec::new();
    timeout(Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            let terminal = matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("terminal event");

    let started: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                title,
                prompt,
                capabilities,
            } => Some((
                subagent_id.clone(),
                parent_tool_call_id.clone(),
                title.clone(),
                prompt.clone(),
                capabilities.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        started.len(),
        1,
        "the sidecar starts exactly one child run: {events:?}"
    );
    assert_eq!(started[0].0, "child-1");
    assert_eq!(
        started[0].1.as_deref(),
        Some("toolu-task-1"),
        "the child run is tied to the launching tool call"
    );
    assert!(started[0].2.contains("Explore"));
    assert!(started[0].3.contains("Inspect"));
    assert!(started[0].4.native_child_events);

    let items: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentItem {
                subagent_id,
                kind,
                text,
                ..
            } if subagent_id == "child-1" => Some((*kind, text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        items,
        vec![
            (SubagentItemKind::Reasoning, "child reasoning".to_owned()),
            (SubagentItemKind::Message, "child answer".to_owned()),
            (SubagentItemKind::Tool, "Bash ls".to_owned()),
        ],
        "child notifications keep their provider order: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "child answer"
        )),
        "child text must not leak into the parent answer: {events:?}"
    );

    let completed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                ..
            } if subagent_id == "child-1" => Some((*status, result_preview.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, SubagentStatus::Completed);
    assert_eq!(completed[0].1.as_deref(), Some("child finished"));
}

#[cfg(unix)]
#[test]
fn ac023_bridge_capabilities_report_child_events_without_child_controls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let adapter = bridge_adapter(&dir.path().join("log"), &dir.path().join("marker"));
    let capabilities = adapter.capabilities();
    assert!(
        capabilities.supports_subagent_events,
        "the sidecar forwards child blocks from parent_tool_use_id messages"
    );
    assert!(!capabilities.supports_subagent_steer);
    assert!(!capabilities.supports_subagent_cancel);
    assert!(!capabilities.supports_child_approval);
    assert!(!capabilities.supports_session_fork);
}

#[cfg(unix)]
#[tokio::test]
async fn session_instructions_forward_to_sidecar_only_when_present() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("instructions.log");
    let marker = dir.path().join("instructions.exit");
    let adapter = bridge_adapter(&log, &marker);

    let mut with_instructions = ctx(dir.path(), "turn-steps-1", Vec::new());
    with_instructions.session_instructions = Some("Use the native steps tool.".to_owned());
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(with_instructions, tx)
        .await
        .expect("start instructions turn");
    drain_to_completion(&mut rx, "instructions").await;

    let (tx, mut rx) = mpsc::channel(32);
    let handle_none = adapter
        .start_turn(ctx(dir.path(), "turn-none-2", Vec::new()), tx)
        .await
        .expect("start plain turn");
    drain_to_completion(&mut rx, "plain").await;

    let lines = log_lines(&log);
    let with_instructions = start_params(&lines, "turn-steps-1");
    assert_eq!(
        with_instructions.pointer("/params/session_instructions"),
        Some(&serde_json::json!("Use the native steps tool."))
    );
    assert_eq!(
        with_instructions.pointer("/params/prompt"),
        Some(&serde_json::json!("hello")),
        "the user prompt stays untouched"
    );
    let plain = start_params(&lines, "turn-none-2");
    assert_eq!(
        plain.pointer("/params/session_instructions"),
        None,
        "a turn without instructions must not add the field: {plain:?}"
    );
    let _ = (handle, handle_none, marker);
}

// Unit 4: background shell tasks arrive as `background.job.updated` notifications keyed by the
// launching tool id, and the adapter maps them onto the shared background job event.
#[cfg(unix)]
#[tokio::test]
async fn bridge_maps_background_job_updates_from_sidecar_notifications() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("background-bridge.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ createInterface }} from "node:readline";
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  if (msg.method !== "turn.start") return;
  const turnId = msg.params.turn_id;
  emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
  emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"running" }} }});
  emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"completed" }} }});
  emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId }} }});
}});"#
    )
    .expect("write script");

    let adapter =
        ClaudeSdkBridgeAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(32);
    adapter
        .start_turn(ctx(dir.path(), "turn-background", Vec::new()), tx)
        .await
        .expect("start turn");

    let mut events = Vec::new();
    timeout(Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            let terminal = matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("terminal event");

    let updates: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::BackgroundJobUpdated { job_id, status, .. } => {
                Some((job_id.clone(), *status))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        updates,
        vec![
            ("toolu-bg".to_owned(), BackgroundTaskStatus::Running),
            ("toolu-bg".to_owned(), BackgroundTaskStatus::Completed),
        ],
        "background job notifications must keep their order and status: {events:?}"
    );
}

// Unit 4: cancelling one background task sends a JSON-RPC request carrying the turn and Braid task
// id, awaits the matching response, and rejects a refusal or a lost sidecar.
#[cfg(unix)]
#[tokio::test]
async fn bridge_cancels_background_task_and_rejects_refusals() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("cancel-background.log");
    let script = dir.path().join("cancel-background.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ appendFileSync }} from "node:fs";
import {{ createInterface }} from "node:readline";
const logPath = process.argv[2];
function log(entry) {{ appendFileSync(logPath, JSON.stringify(entry) + "\n"); }}
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  log({{ event: msg.method ?? "response", request: msg }});
  if (msg.method === "turn.start") {{
    emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: msg.params.turn_id }} }});
    return;
  }}
  if (msg.method === "background_task.cancel") {{
    if (msg.params.task_id === "toolu-exit") process.exit(0);
    emit({{ jsonrpc:"2.0", id: msg.id, result: {{ cancelled: msg.params.task_id === "toolu-bg" }} }});
  }}
}});"#
    )
    .expect("write script");

    let adapter = ClaudeSdkBridgeAdapter::with_command(
        "node",
        vec![
            script.to_string_lossy().into_owned(),
            log.to_string_lossy().into_owned(),
        ],
    );
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx(dir.path(), "turn-cancel-task", Vec::new()), tx)
        .await
        .expect("start turn");
    assert!(matches!(
        next_event(&mut rx, "cancel").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));

    let running = BackgroundTaskSummary {
        status: BackgroundTaskStatus::Running,
        ..Default::default()
    };
    assert!(adapter.can_cancel_background_task(&running));
    let finished = BackgroundTaskSummary {
        status: BackgroundTaskStatus::Completed,
        ..Default::default()
    };
    assert!(!adapter.can_cancel_background_task(&finished));

    timeout(
        EVENT_TIMEOUT,
        adapter.cancel_background_task(&handle, "toolu-bg"),
    )
    .await
    .expect("a cancel must answer within the bound")
    .expect("a known task should be cancelled");

    let refused = timeout(
        EVENT_TIMEOUT,
        adapter.cancel_background_task(&handle, "toolu-missing"),
    )
    .await
    .expect("a refusal must answer within the bound");
    assert!(
        refused.is_err(),
        "a {{cancelled:false}} answer must reject the cancel command"
    );

    let lines = log_lines(&log);
    let requests: Vec<&Value> = lines
        .iter()
        .filter(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("background_task.cancel")
        })
        .collect();
    assert_eq!(requests.len(), 2, "two cancel requests: {lines:?}");
    let first = requests[0];
    assert_eq!(
        first
            .pointer("/request/params/turn_id")
            .and_then(Value::as_str),
        Some("turn-cancel-task")
    );
    assert_eq!(
        first
            .pointer("/request/params/task_id")
            .and_then(Value::as_str),
        Some("toolu-bg")
    );
    assert!(
        first
            .pointer("/request/id")
            .and_then(Value::as_u64)
            .is_some(),
        "a cancel request must carry a numeric id: {first:?}"
    );

    // `toolu-exit` was never tracked as a live background job, so the sidecar exiting mid-request
    // rejects the cancel instead of falling back to terminating an unrelated sidecar.
    let lost = timeout(
        EVENT_TIMEOUT,
        adapter.cancel_background_task(&handle, "toolu-exit"),
    )
    .await
    .expect("a sidecar exit must answer within the bound");
    assert!(
        lost.is_err(),
        "a sidecar that exited before answering must reject the cancel command"
    );
    assert!(
        !log_lines(&log)
            .iter()
            .any(|entry| entry.get("event").and_then(Value::as_str) == Some("turn.cancel")),
        "cancelling one task must not fall back to a turn-level cancel"
    );
}

// A tracked running background task whose graceful sidecar cancel is refused kills the sidecar
// once its owning turn is terminal and the task is the only live background job, and the cancel
// command succeeds because the task is gone.
#[cfg(unix)]
#[tokio::test]
async fn bridge_kills_sidecar_when_tracked_background_task_cancel_is_refused() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("kill-fallback.log");
    let marker = dir.path().join("kill-fallback.exit");
    let script = dir.path().join("kill-fallback.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ appendFileSync, writeFileSync }} from "node:fs";
import {{ createInterface }} from "node:readline";
const [logPath, markerPath] = process.argv.slice(2);
function log(entry) {{ appendFileSync(logPath, JSON.stringify(entry) + "\n"); }}
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
process.on("SIGTERM", () => {{
  writeFileSync(markerPath, "terminated");
  log({{ event: "terminated" }});
  process.exit(0);
}});
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  log({{ event: msg.method ?? "response", request: msg }});
  if (msg.method === "turn.start") {{
    const turnId = msg.params.turn_id;
    emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
    emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"running" }} }});
    emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId }} }});
    return;
  }}
  if (msg.method === "background_task.cancel") {{
    emit({{ jsonrpc:"2.0", id: msg.id, result: {{ cancelled: false }} }});
  }}
}});"#
    )
    .expect("write script");

    let adapter = ClaudeSdkBridgeAdapter::with_command(
        "node",
        vec![
            script.to_string_lossy().into_owned(),
            log.to_string_lossy().into_owned(),
            marker.to_string_lossy().into_owned(),
        ],
    );
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx(dir.path(), "turn-kill", Vec::new()), tx)
        .await
        .expect("start turn");
    assert!(matches!(
        next_event(&mut rx, "kill").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));
    match next_event(&mut rx, "kill").await {
        NormalizedAgentEvent::BackgroundJobUpdated { job_id, status, .. } => {
            assert_eq!(job_id, "toolu-bg");
            assert_eq!(status, BackgroundTaskStatus::Running);
        }
        other => panic!("expected BackgroundJobUpdated, got {other:?}"),
    }
    assert!(matches!(
        next_event(&mut rx, "kill").await,
        NormalizedAgentEvent::TurnCompleted { .. }
    ));

    timeout(
        EVENT_TIMEOUT,
        adapter.cancel_background_task(&handle, "toolu-bg"),
    )
    .await
    .expect("kill fallback must answer within the bound")
    .expect("a tracked task must be cancelled by terminating the sidecar");
    assert!(
        marker.exists(),
        "the sidecar must be terminated when graceful background task cancel is refused"
    );
    assert!(
        log_lines(&log).iter().any(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("background_task.cancel")
        }),
        "the graceful request must be attempted before killing the sidecar"
    );
}

// An active owning turn must keep its sidecar and the original error when a task cancel is
// refused, because terminating the sidecar would strand that still-running turn.
#[cfg(unix)]
#[tokio::test]
async fn bridge_refuses_kill_fallback_for_active_owning_turn() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("kill-refused-active.log");
    let marker = dir.path().join("kill-refused-active.exit");
    let script = dir.path().join("kill-refused-active.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ appendFileSync, writeFileSync }} from "node:fs";
import {{ createInterface }} from "node:readline";
const [logPath, markerPath] = process.argv.slice(2);
function log(entry) {{ appendFileSync(logPath, JSON.stringify(entry) + "\n"); }}
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
process.on("SIGTERM", () => {{
  writeFileSync(markerPath, "terminated");
  log({{ event: "terminated" }});
  process.exit(0);
}});
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  log({{ event: msg.method ?? "response", request: msg }});
  if (msg.method === "turn.start") {{
    const turnId = msg.params.turn_id;
    emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
    emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"running" }} }});
    return;
  }}
  if (msg.method === "background_task.cancel") {{
    emit({{ jsonrpc:"2.0", id: msg.id, result: {{ cancelled: false }} }});
  }}
}});"#
    )
    .expect("write script");

    let adapter = ClaudeSdkBridgeAdapter::with_command(
        "node",
        vec![
            script.to_string_lossy().into_owned(),
            log.to_string_lossy().into_owned(),
            marker.to_string_lossy().into_owned(),
        ],
    );
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx(dir.path(), "turn-active", Vec::new()), tx)
        .await
        .expect("start turn");
    assert!(matches!(
        next_event(&mut rx, "active").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));
    assert!(matches!(
        next_event(&mut rx, "active").await,
        NormalizedAgentEvent::BackgroundJobUpdated { .. }
    ));

    let refused = timeout(
        EVENT_TIMEOUT,
        adapter.cancel_background_task(&handle, "toolu-bg"),
    )
    .await
    .expect("a refusal must answer within the bound");
    let error = refused.expect_err("an active owning turn must prevent the kill fallback");
    assert!(
        matches!(error, braid_core::ports::AdapterError::Protocol(_)),
        "expected a protocol error, got {error:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !marker.exists(),
        "an active turn's sidecar must not be terminated"
    );

    // The shared sidecar still serves turns after refusing the kill fallback.
    let (tx2, mut rx2) = mpsc::channel(32);
    let _second = adapter
        .start_turn(ctx(dir.path(), "turn-active-2", Vec::new()), tx2)
        .await
        .expect("start second turn on the same sidecar");
    assert!(matches!(
        next_event(&mut rx2, "active second").await,
        NormalizedAgentEvent::TurnStarted { .. }
    ));
    assert!(!marker.exists());
}

// A tracked task cancel refusal must not terminate a sidecar that still owns another tracked live
// background task, because that sibling task row would be killed without a terminal update.
#[cfg(unix)]
#[tokio::test]
async fn bridge_refuses_kill_fallback_when_another_tracked_live_task_exists() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("kill-refused-sibling.log");
    let marker = dir.path().join("kill-refused-sibling.exit");
    let script = dir.path().join("kill-refused-sibling.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ appendFileSync, writeFileSync }} from "node:fs";
import {{ createInterface }} from "node:readline";
const [logPath, markerPath] = process.argv.slice(2);
function log(entry) {{ appendFileSync(logPath, JSON.stringify(entry) + "\n"); }}
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
process.on("SIGTERM", () => {{
  writeFileSync(markerPath, "terminated");
  log({{ event: "terminated" }});
  process.exit(0);
}});
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  log({{ event: msg.method ?? "response", request: msg }});
  if (msg.method === "turn.start") {{
    const turnId = msg.params.turn_id;
    emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
    emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"running" }} }});
    emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId }} }});
    return;
  }}
  if (msg.method === "background_task.cancel") {{
    emit({{ jsonrpc:"2.0", id: msg.id, result: {{ cancelled: false }} }});
  }}
}});"#
    )
    .expect("write script");

    let adapter = ClaudeSdkBridgeAdapter::with_command(
        "node",
        vec![
            script.to_string_lossy().into_owned(),
            log.to_string_lossy().into_owned(),
            marker.to_string_lossy().into_owned(),
        ],
    );
    let (tx_a, mut rx_a) = mpsc::channel(32);
    let handle_a = adapter
        .start_turn(ctx(dir.path(), "turn-a", Vec::new()), tx_a)
        .await
        .expect("start turn A");
    let (tx_b, mut rx_b) = mpsc::channel(32);
    let _handle_b = adapter
        .start_turn(ctx(dir.path(), "turn-b", Vec::new()), tx_b)
        .await
        .expect("start turn B");
    for (rx, label) in [(&mut rx_a, "A"), (&mut rx_b, "B")] {
        assert!(matches!(
            next_event(rx, label).await,
            NormalizedAgentEvent::TurnStarted { .. }
        ));
        assert!(matches!(
            next_event(rx, label).await,
            NormalizedAgentEvent::BackgroundJobUpdated { .. }
        ));
        assert!(matches!(
            next_event(rx, label).await,
            NormalizedAgentEvent::TurnCompleted { .. }
        ));
    }

    let refused = timeout(
        EVENT_TIMEOUT,
        adapter.cancel_background_task(&handle_a, "toolu-bg"),
    )
    .await
    .expect("a refusal must answer within the bound");
    let error = refused.expect_err("another live background task must prevent the kill fallback");
    assert!(
        matches!(error, braid_core::ports::AdapterError::Protocol(_)),
        "expected a protocol error, got {error:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !marker.exists(),
        "a sidecar owning another tracked live background task must not be terminated"
    );
}

// Post-terminal background updates route to the retained turn sink until the last task terminal
// status removes it; a later update for the removed sink is ignored without panicking.
#[cfg(unix)]
#[tokio::test]
async fn bridge_routes_post_terminal_background_update_until_last_task_terminates() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("post-terminal-bg.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ createInterface }} from "node:readline";
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  if (msg.method !== "turn.start") return;
  const turnId = msg.params.turn_id;
  emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
  emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"running" }} }});
  emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId }} }});
  setTimeout(() => {{
    emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"completed" }} }});
    emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"completed" }} }});
  }}, 100);
}});"#
    )
    .expect("write script");

    let adapter =
        ClaudeSdkBridgeAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(32);
    adapter
        .start_turn(ctx(dir.path(), "turn-post-bg", Vec::new()), tx)
        .await
        .expect("start turn");

    let mut events = Vec::new();
    timeout(EVENT_TIMEOUT, async {
        while let Some(event) = rx.recv().await {
            let terminal = matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("terminal event");
    assert!(events.iter().any(|event| matches!(
        event,
        NormalizedAgentEvent::BackgroundJobUpdated { status, .. }
            if *status == BackgroundTaskStatus::Running
    )));

    match next_event(&mut rx, "post-terminal").await {
        NormalizedAgentEvent::BackgroundJobUpdated { job_id, status, .. } => {
            assert_eq!(job_id, "toolu-bg");
            assert_eq!(status, BackgroundTaskStatus::Completed);
        }
        other => panic!("expected post-terminal BackgroundJobUpdated, got {other:?}"),
    }
    timeout(EVENT_TIMEOUT, async { while rx.recv().await.is_some() {} })
        .await
        .expect("the sink must close once the last live background task terminated");
}

// A completed turn's live background task keeps its sink routable, and a graceful cancel that
// removes the last task cleans the terminal turn sink so the idle reaper can release the sidecar.
#[cfg(unix)]
#[tokio::test]
async fn bridge_terminal_turn_sink_closes_after_graceful_cancel_of_last_task() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("terminal-cancel-bg.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ createInterface }} from "node:readline";
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  if (msg.method === "turn.start") {{
    const turnId = msg.params.turn_id;
    emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
    emit({{ jsonrpc:"2.0", method:"background.job.updated", params:{{ turn_id: turnId, job_id:"toolu-bg", status:"running" }} }});
    emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId }} }});
    return;
  }}
  if (msg.method === "background_task.cancel") {{
    emit({{ jsonrpc:"2.0", id: msg.id, result: {{ cancelled: true }} }});
  }}
}});"#
    )
    .expect("write script");

    let adapter =
        ClaudeSdkBridgeAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx(dir.path(), "turn-terminal-cancel", Vec::new()), tx)
        .await
        .expect("start turn");

    let mut events = Vec::new();
    timeout(EVENT_TIMEOUT, async {
        while let Some(event) = rx.recv().await {
            let terminal = matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("terminal event");
    assert!(events.iter().any(|event| matches!(
        event,
        NormalizedAgentEvent::BackgroundJobUpdated { status, .. }
            if *status == BackgroundTaskStatus::Running
    )));

    timeout(
        EVENT_TIMEOUT,
        adapter.cancel_background_task(&handle, "toolu-bg"),
    )
    .await
    .expect("cancel must answer within the bound")
    .expect("the retained live task must still cancel gracefully");
    timeout(EVENT_TIMEOUT, async { while rx.recv().await.is_some() {} })
        .await
        .expect("the terminal turn sink must close once no live background task remains");
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_forwards_turn_completion_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("usage.log");
    let marker = dir.path().join("usage.marker");
    let adapter = bridge_adapter(&log, &marker);
    let (tx, mut rx) = mpsc::channel(32);
    let _handle = adapter
        .start_turn(ctx(dir.path(), "turn-xyz", Vec::new()), tx)
        .await
        .expect("start turn");
    let usage = timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnCompleted { usage }) => break usage,
                Some(NormalizedAgentEvent::TurnFailed { message, .. }) => {
                    panic!("turn failed: {message}")
                }
                Some(_) => {}
                None => panic!("stream ended without TurnCompleted"),
            }
        }
    })
    .await
    .expect("turn completed");
    let usage = usage.expect("completion must carry sidecar usage");
    assert_eq!(usage.input_tokens, 1);
    assert_eq!(usage.output_tokens, 1);
    assert_eq!(usage.total_tokens, 2);
}

// Context usage notifications map to ContextUsageUpdated; malformed frames and
// zero windows are ignored, and context.usage is not a terminal event.
#[cfg(unix)]
#[tokio::test]
async fn bridge_maps_context_usage_and_ignores_incomplete_frames() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("context-usage-bridge.mjs");
    let mut f = std::fs::File::create(&script).expect("script");
    writeln!(
        f,
        r#"import {{ createInterface }} from "node:readline";
const rl = createInterface({{ input: process.stdin, crlfDelay: Infinity }});
function emit(frame) {{ process.stdout.write(JSON.stringify(frame) + "\n"); }}
rl.on("line", (line) => {{
  const msg = JSON.parse(line);
  if (msg.method !== "turn.start") return;
  const turnId = msg.params.turn_id;
  emit({{ jsonrpc:"2.0", method:"turn.started", params:{{ turn_id: turnId }} }});
  emit({{ jsonrpc:"2.0", method:"context.usage", params:{{ turn_id: turnId, used_tokens: 1234, window_tokens: 200000 }} }});
  emit({{ jsonrpc:"2.0", method:"context.usage", params:{{ turn_id: turnId, used_tokens: 5000, window_tokens: 0 }} }});
  emit({{ jsonrpc:"2.0", method:"context.usage", params:{{ turn_id: turnId, used_tokens: "bad", window_tokens: 1000 }} }});
  emit({{ jsonrpc:"2.0", method:"context.usage", params:{{ turn_id: turnId, window_tokens: 1000 }} }});
  emit({{ jsonrpc:"2.0", method:"context.usage", params:{{ turn_id: turnId, used_tokens: 100, window_tokens: -1 }} }});
  emit({{ jsonrpc:"2.0", method:"context.usage", type:"context.usage", turn_id: turnId, used_tokens: 2000, window_tokens: 100000 }});
  emit({{ jsonrpc:"2.0", method:"text.delta", params:{{ turn_id: turnId, text: "ok" }} }});
  emit({{ jsonrpc:"2.0", method:"turn.completed", params:{{ turn_id: turnId, usage:{{ input_tokens: 10, output_tokens: 2 }} }} }});
}});"#
    )
    .expect("write script");

    let adapter =
        ClaudeSdkBridgeAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(32);
    adapter
        .start_turn(ctx(dir.path(), "turn-context-usage", Vec::new()), tx)
        .await
        .expect("start turn");

    let mut events = Vec::new();
    timeout(Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            let terminal = matches!(
                event,
                NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
            );
            events.push(event);
            if terminal {
                break;
            }
        }
    })
    .await
    .expect("terminal event");

    let usage: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens,
                window_tokens,
            } => Some((*used_tokens, *window_tokens)),
            _ => None,
        })
        .collect();
    assert_eq!(
        usage,
        vec![(1234, 200000), (2000, 100000)],
        "valid context.usage frames map and incomplete ones are ignored: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "ok"
        )),
        "context.usage must not close the turn stream: {events:?}"
    );
    let completed_usage = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::TurnCompleted { usage } => Some(usage.clone()),
            _ => None,
        })
        .expect("turn.completed must arrive after context.usage")
        .expect("turn.completed carries usage");
    assert_eq!(completed_usage.input_tokens, 10);
    assert_eq!(completed_usage.output_tokens, 2);
    assert_eq!(completed_usage.total_tokens, 12);
}
