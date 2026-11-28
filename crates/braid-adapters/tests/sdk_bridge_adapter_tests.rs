//! Behavior tests for the optional Claude SDK bridge adapter and registry gating.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use braid_adapters::bridge::ClaudeSdkBridgeAdapter;
use braid_adapters::registry::AdapterRegistry;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, TurnContext};
use braid_core::testing::MockProvider;
use braid_protocol::domain::{InteractionMode, PermissionMode, UserMessage};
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
            text: "B done".to_owned()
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
async fn bridge_close_session_terminates_shared_sidecar() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("close.log");
    let marker = dir.path().join("close.exit");
    let adapter = bridge_adapter(&log, &marker);
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx(dir.path(), "turn-close", Vec::new()), tx)
        .await
        .expect("start turn");
    drain_to_completion(&mut rx, "close").await;

    adapter
        .close_session(
            handle
                .provider_session_id
                .as_deref()
                .unwrap_or("session-bridge"),
        )
        .await
        .expect("close_session");

    let appeared = timeout(Duration::from_secs(3), async {
        loop {
            if marker.exists() {
                break true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("exit marker did not appear within bounded wait");
    assert!(appeared, "sidecar exit marker missing");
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
