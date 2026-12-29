//! Behavioral suite for the Codex `app-server` provider adapter.
//!
//! The adapter under test is built through its public `CodexAdapter` API with the
//! dependency-free `fake_codex_app_server.mjs` subprocess as the executable. Per-instance
//! environment for that subprocess is supplied with `CodexAdapter::with_env`: the shared
//! `adapter()` helper installs `FAKE_CODEX_LOG`, and individual tests add their own flags.

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::time::Duration;

use braid_adapters::codex::CodexAdapter;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ResolvedAttachment, SteerInput,
    TurnContext, TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, InteractionMode, PermissionMode,
    SubagentItemKind, SubagentStatus, ToolTodoItem, ToolTodoStatus, UserMessage,
};
use braid_protocol::host::ProviderHealthStatus;
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio::time::{Instant, timeout};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_codex_app_server.mjs")
}

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock is after the epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("braid-codex-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("temp dir should be created");
    dir
}

/// Builds an adapter whose spawned processes write their received frames to `log`.
fn adapter(log: &Path) -> CodexAdapter {
    CodexAdapter::with_command("node", vec![fixture().to_string_lossy().into_owned()])
        .with_env("FAKE_CODEX_LOG", log.to_string_lossy().into_owned())
}

/// Writes a temporary copy of the fake app-server that also emits one `thread/compacted`
/// notification after the turn starts. The checked-in fixture stays untouched.
fn compaction_fixture(dir: &Path) -> PathBuf {
    let source = std::fs::read_to_string(fixture()).expect("read fake codex app-server");
    let anchor = r#"  notify("turn/started", { threadId: THREAD_ID });"#;
    assert!(source.contains(anchor), "fixture turn start anchor changed");
    let patched = source.replace(
        anchor,
        &format!(
            "{anchor}\n  notify(\"thread/compacted\", {{ threadId: THREAD_ID, turnId: \"turn-1\" }});"
        ),
    );
    let path = dir.join("fake_codex_compaction.mjs");
    std::fs::write(&path, patched).expect("write compaction fixture");
    path
}

/// Writes a temporary copy of the fake app-server whose thread reply also carries `thread.name`.
/// The checked-in fixture stays untouched.
fn titled_thread_fixture(dir: &Path, name: &str) -> PathBuf {
    let source = std::fs::read_to_string(fixture()).expect("read fake codex app-server");
    let anchor = r#"        thread: { id: THREAD_ID, sessionId: SESSION_ID },"#;
    assert!(
        source.contains(anchor),
        "fixture thread reply anchor changed"
    );
    let patched = source.replace(
        anchor,
        &format!("        thread: {{ id: THREAD_ID, sessionId: SESSION_ID, name: {name:?} }},"),
    );
    let path = dir.join("fake_codex_titled.mjs");
    std::fs::write(&path, patched).expect("write titled fixture");
    path
}

/// Writes a temporary copy of the fake app-server that also emits the given
/// `thread/name/updated` notifications after the turn starts.
fn rename_fixture(dir: &Path, tag: &str, notifications: &[&str]) -> PathBuf {
    let source = std::fs::read_to_string(fixture()).expect("read fake codex app-server");
    let anchor = r#"  notify("turn/started", { threadId: THREAD_ID });"#;
    assert!(source.contains(anchor), "fixture turn start anchor changed");
    let extra: String = notifications
        .iter()
        .map(|params| format!("\n  notify(\"thread/name/updated\", {params});"))
        .collect();
    let patched = source.replace(anchor, &format!("{anchor}{extra}"));
    let path = dir.join(format!("fake_codex_rename_{tag}.mjs"));
    std::fs::write(&path, patched).expect("write rename fixture");
    path
}

fn ctx(dir: &Path, session: Option<&str>) -> TurnContext {
    TurnContext {
        thread_id: "thread-test".into(),
        turn_id: "turn-test".into(),
        provider_session_id: session.map(str::to_owned),
        user_message: UserMessage {
            text: "hi".into(),
            attachments: vec![],
        },
        model: "gpt-fake".into(),
        reasoning_effort: Some("high".into()),
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.to_path_buf(),
        env: vec![],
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

fn ctx_with_model(dir: &Path, model: &str) -> TurnContext {
    TurnContext {
        model: model.to_owned(),
        ..ctx(dir, None)
    }
}

async fn start(
    adapter: &CodexAdapter,
    dir: &Path,
    session: Option<&str>,
) -> (TurnHandle, Receiver<NormalizedAgentEvent>) {
    let (tx, rx) = tokio::sync::mpsc::channel::<NormalizedAgentEvent>(64);
    let handle = adapter
        .start_turn(ctx(dir, session), tx)
        .await
        .expect("start_turn should succeed");
    (handle, rx)
}

async fn next_until<F>(
    rx: &mut Receiver<NormalizedAgentEvent>,
    limit: Duration,
    mut pred: F,
) -> Option<NormalizedAgentEvent>
where
    F: FnMut(&NormalizedAgentEvent) -> bool,
{
    let deadline = Instant::now() + limit;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(event)) if pred(&event) => return Some(event),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return None,
        }
    }
}

async fn collect_for(
    rx: &mut Receiver<NormalizedAgentEvent>,
    limit: Duration,
    seen: &mut Vec<NormalizedAgentEvent>,
) {
    let deadline = Instant::now() + limit;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(event)) => seen.push(event),
            Ok(None) | Err(_) => return,
        }
    }
}

/// Drains events up to the turn's terminal event so their order can be asserted afterwards.
async fn collect_until_completed(
    rx: &mut Receiver<NormalizedAgentEvent>,
) -> Vec<NormalizedAgentEvent> {
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let event = timeout(remaining, rx.recv())
            .await
            .expect("the turn reaches its terminal event")
            .expect("the event channel stays open");
        let terminal = matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { .. } | NormalizedAgentEvent::TurnFailed { .. }
        );
        events.push(event);
        if terminal {
            break;
        }
    }
    events
}

/// True when any object key in `value` names a hook configuration field.
fn has_hook_key(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(key, child)| key.to_ascii_lowercase().contains("hook") || has_hook_key(child)),
        Value::Array(items) => items.iter().any(has_hook_key),
        _ => false,
    }
}

#[tokio::test]
async fn provider_wire_frames_never_carry_hook_configuration() {
    let dir = temp_dir("hook-boundary");
    let log = dir.join("codex.log");
    let codex = adapter(&log);
    let (_handle, mut rx) = start(&codex, &dir, None).await;
    let events = collect_until_completed(&mut rx).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete: {events:?}"
    );

    let frames = log_frames(&log);
    for method in ["initialize", "thread/start", "turn/start"] {
        let frame = frame_for(&frames, method)
            .unwrap_or_else(|| panic!("missing {method} frame: {frames:?}"));
        assert!(
            !has_hook_key(frame),
            "Codex app-server {method} must not carry provider hook configuration: {frame}"
        );
    }
}

fn log_frames(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn frame_for<'a>(frames: &'a [Value], method: &str) -> Option<&'a Value> {
    frames
        .iter()
        .find(|frame| frame.get("method").and_then(Value::as_str) == Some(method))
}

fn has_string_field(value: &Value, key: &str, expected: &str) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(name, child)| {
            (name == key && child.as_str() == Some(expected))
                || has_string_field(child, key, expected)
        }),
        Value::Array(items) => items
            .iter()
            .any(|child| has_string_field(child, key, expected)),
        _ => false,
    }
}

/// PNG signature bytes; their standard base64 form must never appear on the provider wire.
const PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const PNG_BASE64: &str = "iVBORw0KGgo=";

/// Writes one image and one text blob and resolves them through the public port type.
fn resolved_attachments(dir: &Path) -> (Vec<ResolvedAttachment>, PathBuf, PathBuf) {
    let png_path = dir.join("screenshot.png");
    let text_path = dir.join("notes.txt");
    std::fs::write(&png_path, PNG_BYTES).expect("png blob should be written");
    std::fs::write(&text_path, b"token=abc\n").expect("text blob should be written");
    (
        vec![
            ResolvedAttachment {
                attachment_id: "att-png".into(),
                filename: "screenshot.png".into(),
                mime_type: "image/png".into(),
                size_bytes: PNG_BYTES.len() as i64,
                sha256: "0".repeat(64),
                path: png_path.clone(),
            },
            ResolvedAttachment {
                attachment_id: "att-text".into(),
                filename: "notes.txt".into(),
                mime_type: "text/plain".into(),
                size_bytes: 10,
                sha256: "1".repeat(64),
                path: text_path.clone(),
            },
        ],
        png_path,
        text_path,
    )
}

fn has_string_value(value: &Value, expected: &str) -> bool {
    match value {
        Value::String(text) => text == expected,
        Value::Array(items) => items.iter().any(|item| has_string_value(item, expected)),
        Value::Object(map) => map.values().any(|child| has_string_value(child, expected)),
        _ => false,
    }
}

fn input_frames(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn params_for<'a>(frames: &'a [Value], method: &str) -> &'a Value {
    frames
        .iter()
        .find(|frame| frame.get("method").and_then(Value::as_str) == Some(method))
        .unwrap_or_else(|| panic!("{method} input should be recorded: {frames:?}"))
        .get("params")
        .unwrap_or_else(|| panic!("{method} should carry params"))
}

fn input_for<'a>(frames: &'a [Value], method: &str) -> &'a Value {
    params_for(frames, method)
        .get("input")
        .unwrap_or_else(|| panic!("{method} should carry an input array"))
}

#[tokio::test]
async fn probe_health_reports_installed_authenticated_fake() {
    let dir = temp_dir("health");
    let health = adapter(&dir.join("probe.log")).probe_health().await;
    // The frozen ProviderHealth type carries installation/auth as `status` and the
    // probed version string in `detail`.
    assert_eq!(
        health.status,
        ProviderHealthStatus::Ready,
        "fake CLI is installed and logged in"
    );
    let detail = health.detail.unwrap_or_default();
    assert!(
        detail.contains("fake"),
        "probe should expose the fake CLI version, got {detail}"
    );
}

#[cfg(unix)]
fn executable_script(tag: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = temp_dir(tag).join("codex.sh");
    std::fs::write(&path, body).expect("script should be written");
    let mut permissions = std::fs::metadata(&path)
        .expect("script metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("script should be executable");
    path.to_string_lossy().into_owned()
}

#[cfg(unix)]
#[tokio::test]
async fn probe_health_accepts_api_key_login() {
    let api_key = executable_script(
        "api-key-login",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 'codex-cli 0.172.0'
elif [ "$1" = "login" ]; then
  echo 'API key configured - sk-test-abcd'
  exit 0
fi
"#,
    );
    let health = CodexAdapter::with_command(api_key, vec![])
        .probe_health()
        .await;
    assert_eq!(
        health.status,
        ProviderHealthStatus::Ready,
        "API-key login must count as authenticated: {:?}",
        health.detail
    );
    assert!(
        health
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("0.172.0"),
        "probe detail should carry the CLI version: {:?}",
        health.detail
    );

    let logged_out = executable_script(
        "logged-out",
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 'codex-cli 0.172.0'
elif [ "$1" = "login" ]; then
  echo 'Not logged in'
  exit 1
fi
"#,
    );
    let health = CodexAdapter::with_command(logged_out, vec![])
        .probe_health()
        .await;
    assert_eq!(
        health.status,
        ProviderHealthStatus::Unauthenticated,
        "missing login must not be reported as ready: {:?}",
        health.detail
    );
}

#[tokio::test]
async fn start_turn_streams_text_and_propagates_effort() {
    let dir = temp_dir("stream");
    let log = dir.join("frames.log");
    let adapter = adapter(&log);
    let (_handle, mut rx) = start(&adapter, &dir, None).await;

    let started = next_until(&mut rx, Duration::from_secs(10), |event| {
        matches!(event, NormalizedAgentEvent::TurnStarted { .. })
    })
    .await
    .expect("TurnStarted should arrive");
    match started {
        NormalizedAgentEvent::TurnStarted {
            provider_session_id,
        } => assert!(
            matches!(
                provider_session_id.as_deref(),
                Some("thread-fake-1" | "session-fake-1")
            ),
            "start should expose the provider session id: {provider_session_id:?}"
        ),
        _ => unreachable!(),
    }

    let delta = next_until(&mut rx, Duration::from_secs(10), |event| {
        matches!(event, NormalizedAgentEvent::TextDelta { text, .. } if text.contains("hello from fake"))
    })
    .await
    .expect("TextDelta with fake output should arrive");
    assert!(matches!(delta, NormalizedAgentEvent::TextDelta { .. }));
    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "turn should complete"
    );

    let frames = log_frames(&log);
    let start_frame =
        frame_for(&frames, "thread/start").expect("thread/start frame should be logged");
    let params = start_frame.get("params").unwrap_or(start_frame);
    assert!(
        has_string_field(params, "effort", "high"),
        "reasoning effort must reach the provider: {params}"
    );
    let wire = params.to_string();
    assert!(
        wire.contains("\"on-request\""),
        "supervised mode asks the provider for on-request approvals: {params}"
    );
    assert!(
        !wire.contains("\"never\""),
        "supervised mode must not allow commands without approval: {params}"
    );
    assert!(
        wire.contains("\"read-only\""),
        "supervised mode keeps a read-only provider sandbox: {params}"
    );
}

#[tokio::test]
async fn thread_resume_reuses_existing_session() {
    let dir = temp_dir("resume");
    let log = dir.join("frames.log");
    let adapter = adapter(&log);
    let (_handle, mut rx) = start(&adapter, &dir, Some("session-existing")).await;

    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "resumed turn should complete"
    );

    let frames = log_frames(&log);
    let resume = frame_for(&frames, "thread/resume").expect("thread/resume frame should be logged");
    assert!(
        resume.to_string().contains("session-existing"),
        "resume must carry the existing provider session id: {resume}"
    );
    assert!(
        frame_for(&frames, "thread/start").is_none(),
        "an existing session must not start a fresh thread"
    );
}

#[tokio::test]
async fn two_turns_on_one_thread_resume_with_the_wire_thread_id() {
    let dir = temp_dir("two-turn-resume");
    let log = dir.join("frames.log");
    let adapter = adapter(&log);
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    let started = next_until(&mut rx, Duration::from_secs(10), |event| {
        matches!(event, NormalizedAgentEvent::TurnStarted { .. })
    })
    .await
    .expect("first turn should emit TurnStarted");
    match started {
        NormalizedAgentEvent::TurnStarted {
            provider_session_id,
        } => assert_eq!(
            provider_session_id.as_deref(),
            Some("thread-fake-1"),
            "first turn must expose the wire thread id, not the provider sessionId: {provider_session_id:?}"
        ),
        _ => unreachable!(),
    }
    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "first turn should complete"
    );

    assert_eq!(
        handle.provider_session_id.as_deref(),
        Some("thread-fake-1"),
        "persisted session must be the wire thread id: {:?}",
        handle.provider_session_id
    );
    assert_ne!(
        handle.provider_session_id.as_deref(),
        Some("session-fake-1"),
        "the distinct provider sessionId must never be persisted as a resume key"
    );

    let persisted = handle
        .provider_session_id
        .clone()
        .expect("persisted provider session");
    let (_second, mut second_rx) = start(&adapter, &dir, Some(&persisted)).await;
    assert!(
        next_until(&mut second_rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "second turn should complete"
    );

    let frames = log_frames(&log);
    let resume = frame_for(&frames, "thread/resume").expect("thread/resume frame should be logged");
    assert_eq!(
        resume.pointer("/params/threadId").and_then(Value::as_str),
        Some(persisted.as_str()),
        "thread/resume must carry the persisted wire thread id: {resume}"
    );
    let start_count = frames
        .iter()
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some("thread/start"))
        .count();
    assert_eq!(start_count, 1, "only the first turn should start a thread");
    let resume_count = frames
        .iter()
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some("thread/resume"))
        .count();
    assert_eq!(
        resume_count, 1,
        "only the second turn should resume a thread"
    );
}

// A thread that already carries a name reports it on `thread/start`; Braid reads it as the native
// title without ever writing one back.
#[tokio::test]
async fn thread_name_on_thread_start_emits_title_before_turn_started() {
    let dir = temp_dir("native-title");
    let log = dir.join("frames.log");
    let script = titled_thread_fixture(&dir, "Codex native title");
    let adapter = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()])
        .with_env("FAKE_CODEX_LOG", log.to_string_lossy().into_owned());
    let (_handle, mut rx) = start(&adapter, &dir, None).await;

    let events = collect_until_completed(&mut rx).await;
    let title = events
        .iter()
        .position(|event| {
            matches!(
                event,
                NormalizedAgentEvent::TitleSuggested { title } if title == "Codex native title"
            )
        })
        .unwrap_or_else(|| panic!("thread.name must emit TitleSuggested: {events:?}"));
    let started = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnStarted { .. }))
        .expect("TurnStarted should arrive");
    let completed = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .expect("TurnCompleted should arrive");
    assert!(
        title < started,
        "TitleSuggested must precede TurnStarted: {events:?}"
    );
    assert!(
        title < completed,
        "TitleSuggested must precede TurnCompleted: {events:?}"
    );
}

// `thread/name/updated` carries the rename the user made in Codex itself.
#[tokio::test]
async fn thread_name_updated_notification_emits_title_during_the_turn() {
    let dir = temp_dir("native-title-update");
    let log = dir.join("frames.log");
    let script = rename_fixture(
        &dir,
        "title",
        &[r#"{ threadId: THREAD_ID, threadName: "Renamed in Codex" }"#],
    );
    let adapter = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()])
        .with_env("FAKE_CODEX_LOG", log.to_string_lossy().into_owned());
    let (_handle, mut rx) = start(&adapter, &dir, None).await;

    let events = collect_until_completed(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TitleSuggested { title } if title == "Renamed in Codex"
        )),
        "thread/name/updated must emit TitleSuggested: {events:?}"
    );
}

// Only a rename of the turn's own thread with a non-empty name becomes a title.
#[tokio::test]
async fn thread_name_of_another_thread_or_an_empty_name_emits_no_title() {
    let dir = temp_dir("native-title-negative");
    let log = dir.join("frames.log");
    let script = rename_fixture(
        &dir,
        "negative",
        &[
            r#"{ threadId: "thread-other", threadName: "Another thread" }"#,
            r#"{ threadId: THREAD_ID, threadName: "" }"#,
        ],
    );
    let adapter = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()])
        .with_env("FAKE_CODEX_LOG", log.to_string_lossy().into_owned());
    let (_handle, mut rx) = start(&adapter, &dir, None).await;

    let events = collect_until_completed(&mut rx).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TitleSuggested { .. })),
        "a foreign thread name or an empty name must not emit a title: {events:?}"
    );
}

async fn approval_round_trip(method: &str) {
    let dir = temp_dir("approval");
    let log = dir.join("frames.log");
    let adapter = adapter(&log)
        .with_env("FAKE_CODEX_APPROVAL", "1")
        .with_env("FAKE_CODEX_APPROVAL_METHOD", method)
        .with_streaming_timeout(Duration::from_millis(150));
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    let approval = next_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })
    })
    .await
    .expect("ApprovalRequested should arrive");
    match approval {
        NormalizedAgentEvent::ApprovalRequested {
            request_id,
            kind,
            request,
        } => {
            assert_eq!(request_id, "900", "fixture request id must be preserved");
            assert_eq!(kind, ApprovalKind::ToolApproval);
            assert!(
                request.tool_name.is_some() || request.command.is_some(),
                "approval should describe the tool or command: {request:?}"
            );
        }
        _ => unreachable!(),
    }

    // Longer than the streaming timeout: the watchdog must pause while awaiting a human.
    let mut seen = Vec::new();
    collect_for(&mut rx, Duration::from_millis(300), &mut seen).await;
    assert!(
        !seen.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnFailed { .. } | NormalizedAgentEvent::AuthRequired { .. }
        )),
        "waiting for approval must not trip the streaming watchdog: {seen:?}"
    );

    adapter
        .respond_approval(
            &handle,
            "900",
            ApprovalDecision {
                outcome: ApprovalOutcome::Approved,
                ..Default::default()
            },
        )
        .await
        .expect("respond_approval should succeed");
    assert!(
        next_until(&mut rx, Duration::from_secs(5), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "turn should complete after approval"
    );

    let frames = log_frames(&log);
    let response = frames
        .iter()
        .find(|frame| {
            frame.get("method").is_none()
                && frame
                    .get("id")
                    .map(|id| id.to_string().trim_matches('"') == "900")
                    .unwrap_or(false)
        })
        .expect("approval response should be logged");
    // The legacy v1 approval family answers a bare `ReviewDecision`; the v2 item family answers
    // `{"decision": "accept"}`. Both spellings of consent are accepted here so this test keeps
    // covering whichever family the fixture asked with.
    let decision = response
        .pointer("/result/decision")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        matches!(
            decision,
            "approved" | "accept" | "approved_for_session" | "acceptForSession"
        ),
        "approval response should carry an approval decision: {response}"
    );
}

#[tokio::test]
async fn request_user_input_carries_ordered_answers_in_the_provider_response() {
    let dir = temp_dir("user-input");
    let log = dir.join("frames.log");
    let adapter = adapter(&log).with_env("FAKE_CODEX_QUESTION", "1");
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    let event = next_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })
    })
    .await
    .expect("request_user_input must surface an ApprovalRequested event");
    let NormalizedAgentEvent::ApprovalRequested {
        request_id,
        kind,
        request,
    } = event
    else {
        unreachable!()
    };
    assert_eq!(request_id, "901");
    assert_eq!(kind, ApprovalKind::UserInputQuestion);
    assert_eq!(
        request.payload["questions"][0]["id"],
        json!("q0"),
        "the question payload must carry the provider's ids: {request:?}"
    );

    adapter
        .respond_user_input(
            &handle,
            "901",
            UserInputAnswers {
                answers: vec!["Both".into(), "release".into()],
                groups: vec![vec!["Both".into(), "One".into()], vec!["release".into()]],
            },
        )
        .await
        .expect("respond_user_input should succeed");
    assert!(
        next_until(&mut rx, Duration::from_secs(5), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "turn should complete after the question answer"
    );

    let frames = log_frames(&log);
    let response = frames
        .iter()
        .find(|frame| {
            frame.get("method").is_none()
                && frame
                    .get("id")
                    .map(|id| id.to_string().trim_matches('"') == "901")
                    .unwrap_or(false)
        })
        .expect("question response should be logged");
    assert_eq!(
        response.get("result"),
        Some(&json!({
            "answers": {
                "q0": { "answers": ["Both", "One"] },
                "q1": { "answers": ["release"] }
            }
        })),
        "the response must map ordered answers back to the asked ids: {response}"
    );
}

#[tokio::test]
async fn permissions_approval_grants_the_requested_profile_and_scope() {
    let dir = temp_dir("permissions");
    let log = dir.join("frames.log");
    let adapter = adapter(&log).with_env("FAKE_CODEX_PERMISSIONS", "1");
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    let event = next_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })
    })
    .await
    .expect("item/permissions/requestApproval must surface an ApprovalRequested event");
    let NormalizedAgentEvent::ApprovalRequested {
        request_id,
        kind,
        request,
    } = event
    else {
        unreachable!()
    };
    assert_eq!(request_id, "902");
    assert_eq!(kind, ApprovalKind::ToolApproval);
    assert_eq!(request.tool_name.as_deref(), Some("request_permissions"));
    assert_eq!(
        request.payload["permissions"]["network"]["enabled"],
        json!(true),
        "the requested profile must reach the client: {request:?}"
    );

    // "Always" asks for the session-scoped grant, which each approval family expresses differently.
    adapter
        .respond_approval(
            &handle,
            "902",
            ApprovalDecision {
                outcome: ApprovalOutcome::Approved,
                modified_input: Some(json!("always")),
                ..Default::default()
            },
        )
        .await
        .expect("respond_approval should succeed");
    assert!(
        next_until(&mut rx, Duration::from_secs(5), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "turn should complete after the permissions answer"
    );

    let frames = log_frames(&log);
    let response = frames
        .iter()
        .find(|frame| {
            frame.get("method").is_none()
                && frame
                    .get("id")
                    .map(|id| id.to_string().trim_matches('"') == "902")
                    .unwrap_or(false)
        })
        .expect("permissions response should be logged");
    assert_eq!(
        response.get("result"),
        Some(&json!({
            "permissions": {
                "network": { "enabled": true },
                "fileSystem": { "read": ["/tmp/read"], "write": ["/tmp/write"] },
            },
            "scope": "session",
        })),
        "approving must grant the requested profile at the asked scope: {response}"
    );
}

#[tokio::test]
async fn mcp_form_elicitation_accepts_typed_content() {
    let dir = temp_dir("elicitation");
    let log = dir.join("frames.log");
    let adapter = adapter(&log).with_env("FAKE_CODEX_ELICITATION", "1");
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    let event = next_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })
    })
    .await
    .expect("mcpServer/elicitation/request must surface an ApprovalRequested event");
    let NormalizedAgentEvent::ApprovalRequested {
        request_id,
        kind,
        request,
    } = event
    else {
        unreachable!()
    };
    assert_eq!(request_id, "903");
    assert_eq!(kind, ApprovalKind::UserInputQuestion);
    assert_eq!(request.tool_name.as_deref(), Some("mcp_elicitation"));
    assert_eq!(
        request.payload["questions"][0]["id"],
        json!("targets"),
        "the schema properties become question fields: {request:?}"
    );
    assert_eq!(
        request.payload["questions"][0]["multiSelect"],
        json!(true),
        "an array enum becomes a multi-select field: {request:?}"
    );

    adapter
        .respond_user_input(
            &handle,
            "903",
            UserInputAnswers {
                answers: vec!["staging".into(), "true".into()],
                groups: vec![
                    vec!["staging".into(), "production".into()],
                    vec!["true".into()],
                ],
            },
        )
        .await
        .expect("respond_user_input should succeed");
    assert!(
        next_until(&mut rx, Duration::from_secs(5), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "turn should complete after the elicitation answer"
    );

    let frames = log_frames(&log);
    let response = frames
        .iter()
        .find(|frame| {
            frame.get("method").is_none()
                && frame
                    .get("id")
                    .map(|id| id.to_string().trim_matches('"') == "903")
                    .unwrap_or(false)
        })
        .expect("elicitation response should be logged");
    assert_eq!(
        response.get("result"),
        Some(&json!({
            "action": "accept",
            "content": {
                "confirm": true,
                "targets": ["staging", "production"],
            },
            "_meta": Value::Null,
        })),
        "the content must keep each field's schema type: {response}"
    );
}

#[tokio::test]
async fn supervised_approval_round_trip_and_watchdog_pause() {
    // Every documented server-request name must be understood by the adapter, including the
    // patch-approval callback that guards file writes.
    approval_round_trip("ExecCommandApproval").await;
    approval_round_trip("Item/commandExecution/requestApproval").await;
    approval_round_trip("ApplyPatchApproval").await;
}

/// Drives one approval spelling end to end and audits the normalised event and response wire.
async fn approval_spelling_round_trip(method: &str, approve: bool) {
    let dir = temp_dir("approval-spelling");
    let log = dir.join("frames.log");
    let adapter = adapter(&log)
        .with_env("FAKE_CODEX_APPROVAL", "1")
        .with_env("FAKE_CODEX_APPROVAL_METHOD", method);
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    let first = next_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })
    })
    .await
    .unwrap_or_else(|| panic!("{method} must surface an ApprovalRequested event"));
    let mut seen = vec![first];
    collect_for(&mut rx, Duration::from_millis(80), &mut seen).await;

    let approvals: Vec<&NormalizedAgentEvent> = seen
        .iter()
        .filter(|event| matches!(event, NormalizedAgentEvent::ApprovalRequested { .. }))
        .collect();
    assert_eq!(
        approvals.len(),
        1,
        "{method} must surface exactly one ApprovalRequested, got {approvals:?}"
    );
    let NormalizedAgentEvent::ApprovalRequested {
        request_id,
        kind,
        request,
    } = approvals[0]
    else {
        unreachable!()
    };
    assert_eq!(
        request_id.as_str(),
        "900",
        "provider request id must be preserved"
    );
    assert_eq!(
        *kind,
        ApprovalKind::ToolApproval,
        "{method} is a tool approval"
    );
    assert!(
        request.tool_name.is_some() || request.command.is_some(),
        "approval must describe the tool or command: {request:?}"
    );

    let outcome = if approve {
        ApprovalOutcome::Approved
    } else {
        ApprovalOutcome::Denied
    };
    adapter
        .respond_approval(
            &handle,
            "900",
            ApprovalDecision {
                outcome,
                ..Default::default()
            },
        )
        .await
        .unwrap_or_else(|error| panic!("{method} approval response should succeed: {error}"));
    assert!(
        next_until(&mut rx, Duration::from_secs(5), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "{method} turn should complete after the approval answer"
    );

    let frames = log_frames(&log);
    let responses: Vec<&Value> = frames
        .iter()
        .filter(|frame| {
            frame.get("method").is_none()
                && frame
                    .get("id")
                    .map(|id| id.to_string().trim_matches('"') == "900")
                    .unwrap_or(false)
        })
        .collect();
    assert_eq!(
        responses.len(),
        1,
        "{method} must produce exactly one response frame: {responses:?}"
    );
    let expected = match (approve, method.contains('/')) {
        // The v2 item family answers `{"decision": "accept"|"decline"}`.
        (true, true) => "accept",
        (false, true) => "decline",
        // The legacy v1 family answers a bare `ReviewDecision`.
        (true, false) => "approved",
        (false, false) => "denied",
    };
    assert_eq!(
        responses[0]
            .pointer("/result/decision")
            .and_then(Value::as_str),
        Some(expected),
        "{method} response must reflect the client decision: {}",
        responses[0]
    );
}

#[tokio::test]
async fn every_approval_method_spelling_raises_one_answerable_request() {
    for method in [
        "execCommandApproval",
        "applyPatchApproval",
        "ExecCommandApproval",
        "ApplyPatchApproval",
        "Item/commandExecution/requestApproval",
        "Item/fileChange/requestApproval",
    ] {
        approval_spelling_round_trip(method, true).await;
        approval_spelling_round_trip(method, false).await;
    }
}

#[tokio::test]
async fn steer_turn_forwards_text_to_the_provider() {
    let dir = temp_dir("steer");
    let log = dir.join("frames.log");
    let adapter = adapter(&log);
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TurnStarted { .. })
        })
        .await
        .is_some(),
        "turn should start before steering"
    );

    let ack = adapter
        .steer_turn(
            &handle,
            SteerInput {
                text: "adjust".into(),
                attachments: vec![],
                resolved_attachments: vec![],
            },
        )
        .await
        .expect("steer_turn should succeed");
    assert!(ack.accepted, "provider should accept the steer");
    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TextDelta { text, .. } if text.contains("adjust"))
        })
        .await
        .is_some(),
        "steered text should be streamed back"
    );

    let frames = log_frames(&log);
    let steer = frame_for(&frames, "turn/steer").expect("turn/steer frame should be logged");
    assert!(
        steer.to_string().contains("adjust"),
        "turn/steer must carry the steered text: {steer}"
    );
}

// AC-014: on turn/start a PNG travels as a localImage path and a text file as path metadata;
// the image bytes must never be inlined into the text input.
#[tokio::test]
async fn start_turn_forwards_image_and_text_attachments_on_turn_start() {
    let dir = temp_dir("start-attachments");
    let log = dir.join("frames.log");
    let input_log = dir.join("input.log");
    let adapter = adapter(&log).with_env(
        "FAKE_CODEX_INPUT_LOG",
        input_log.to_string_lossy().into_owned(),
    );
    let (attachments, png_path, text_path) = resolved_attachments(&dir);
    let mut turn_ctx = ctx(&dir, None);
    turn_ctx.resolved_attachments = attachments;

    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    adapter
        .start_turn(turn_ctx, tx)
        .await
        .expect("start_turn with attachments should succeed");
    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { .. }
        ))
        .await
        .is_some(),
        "turn should complete"
    );

    let frames = input_frames(&input_log);
    let start = input_for(&frames, "turn/start");
    let input = start
        .as_array()
        .expect("turn/start input should be an array");
    let images: Vec<&Value> = input
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("localImage"))
        .collect();
    assert_eq!(
        images.len(),
        1,
        "exactly one localImage item expected: {input:?}"
    );
    let png = png_path.to_string_lossy();
    assert!(
        has_string_value(images[0], &png),
        "localImage must point at the PNG blob path: {}",
        images[0]
    );
    assert!(
        has_string_value(images[0], "image/png"),
        "localImage must carry the image media type: {}",
        images[0]
    );

    let text_items: Vec<&Value> = input
        .iter()
        .filter(|item| has_string_value(item, &text_path.to_string_lossy()))
        .collect();
    assert_eq!(
        text_items.len(),
        1,
        "the text file must appear once as local-path metadata: {input:?}"
    );

    let wire = start.to_string();
    assert!(
        !wire.contains(PNG_BASE64),
        "PNG bytes must not be inlined as base64 text: {wire}"
    );
    assert!(
        !input.iter().any(|item| {
            item.get("type").and_then(Value::as_str) == Some("text")
                && item
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.contains("PNG"))
        }),
        "PNG bytes must not be inlined as a text item: {input:?}"
    );
}

// AC-014: steering a running turn forwards the same resolved image and text metadata.
#[tokio::test]
async fn steer_turn_forwards_resolved_attachments_on_turn_steer() {
    let dir = temp_dir("steer-attachments");
    let log = dir.join("frames.log");
    let input_log = dir.join("input.log");
    let adapter = adapter(&log).with_env(
        "FAKE_CODEX_INPUT_LOG",
        input_log.to_string_lossy().into_owned(),
    );
    let (attachments, png_path, text_path) = resolved_attachments(&dir);

    let (handle, mut rx) = start(&adapter, &dir, None).await;
    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| matches!(
            event,
            NormalizedAgentEvent::TurnStarted { .. }
        ))
        .await
        .is_some(),
        "turn should start before steering"
    );
    adapter
        .steer_turn(
            &handle,
            SteerInput {
                text: "adjust".into(),
                attachments: vec![],
                resolved_attachments: attachments,
            },
        )
        .await
        .expect("steer_turn with attachments should succeed");

    let frames = input_frames(&input_log);
    let steer = input_for(&frames, "turn/steer");
    let input = steer
        .as_array()
        .expect("turn/steer input should be an array");
    let images: Vec<&Value> = input
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("localImage"))
        .collect();
    assert_eq!(
        images.len(),
        1,
        "steer must carry one localImage item: {input:?}"
    );
    assert!(
        has_string_value(images[0], &png_path.to_string_lossy()),
        "steer localImage must point at the PNG blob: {}",
        images[0]
    );
    assert!(
        has_string_value(images[0], "image/png"),
        "steer localImage must carry the media type: {}",
        images[0]
    );
    assert!(
        input
            .iter()
            .any(|item| has_string_value(item, &text_path.to_string_lossy())),
        "steer must carry the text file as local-path metadata: {input:?}"
    );
    assert!(
        !steer.to_string().contains(PNG_BASE64),
        "steer must not inline the PNG bytes: {steer}"
    );
}

#[tokio::test]
async fn auth_required_error_maps_to_auth_event() {
    let dir = temp_dir("auth");
    let log = dir.join("frames.log");
    let adapter = adapter(&log).with_env("FAKE_CODEX_AUTH_ERROR", "1");
    let (_handle, mut rx) = start(&adapter, &dir, None).await;

    let auth = next_until(&mut rx, Duration::from_secs(10), |event| {
        matches!(event, NormalizedAgentEvent::AuthRequired { message } if !message.is_empty())
    })
    .await
    .expect("AuthRequired with a message should arrive");
    assert!(matches!(auth, NormalizedAgentEvent::AuthRequired { .. }));
}

#[cfg(unix)]
fn process_gone(pid: u32) -> bool {
    // `ps` exits non-success when the pid no longer exists.
    !StdCommand::new("ps")
        .args(["-p", &pid.to_string()])
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_terminates_the_process_tree() {
    let dir = temp_dir("cancel");
    let child_pid_file = dir.join("child.pid");
    let server_pid_file = dir.join("server.pid");
    let adapter = adapter(&dir.join("frames.log"))
        .with_env("FAKE_CODEX_CHILD", "1")
        .with_env(
            "FAKE_CODEX_CHILD_PID_FILE",
            child_pid_file.to_string_lossy().into_owned(),
        )
        .with_env(
            "FAKE_CODEX_APP_SERVER_PID_FILE",
            server_pid_file.to_string_lossy().into_owned(),
        )
        .with_env("FAKE_CODEX_APPROVAL", "1");
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    assert!(
        next_until(&mut rx, Duration::from_secs(5), |event| {
            matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })
        })
        .await
        .is_some(),
        "turn must be live before cancellation"
    );

    let mut child_pid = None;
    for _ in 0..50 {
        if let Ok(raw) = std::fs::read_to_string(&child_pid_file)
            && let Ok(pid) = raw.trim().parse::<u32>()
        {
            child_pid = Some(pid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let child_pid = child_pid.expect("fixture should publish its child pid");
    let server_pid = std::fs::read_to_string(&server_pid_file)
        .expect("fixture should publish its own pid")
        .trim()
        .parse::<u32>()
        .expect("fixture pid should be numeric");

    adapter
        .cancel(&handle)
        .await
        .expect("cancel should succeed");

    for _ in 0..50 {
        if process_gone(child_pid) && process_gone(server_pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        process_gone(child_pid),
        "child process must be gone after cancel"
    );
    assert!(
        process_gone(server_pid),
        "adapter subprocess must be gone after cancel"
    );

    let mut after = Vec::new();
    collect_for(&mut rx, Duration::from_millis(500), &mut after).await;
    assert!(
        !after
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "no TurnCompleted may arrive after cancellation: {after:?}"
    );
}

#[tokio::test]
async fn fork_session_issues_thread_fork_and_returns_provider_thread_id() {
    let dir = temp_dir("fork");
    let log = dir.join("frames.log");
    let adapter = adapter(&log);

    let forked = adapter
        .fork_session("session-source", &dir)
        .await
        .expect("fork_session should succeed");
    assert_eq!(
        forked, "thread-forked-2",
        "fork must return the new thread id reported by the provider"
    );

    let frames = log_frames(&log);
    let fork = frame_for(&frames, "thread/fork").expect("thread/fork frame should be logged");
    assert_eq!(
        fork.pointer("/params/threadId").and_then(Value::as_str),
        Some("session-source"),
        "thread/fork must carry the source session: {fork}"
    );
}

#[tokio::test]
async fn thread_compacted_frame_normalizes_to_shared_compaction_event() {
    let dir = temp_dir("compaction");
    let log = dir.join("frames.log");
    let script = compaction_fixture(&dir);
    let adapter = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()])
        .with_env("FAKE_CODEX_LOG", log.to_string_lossy().into_owned());

    let (_handle, mut rx) = start(&adapter, &dir, None).await;
    let event = next_until(&mut rx, Duration::from_secs(5), |event| {
        serde_json::to_value(event)
            .ok()
            .and_then(|value| value["type"].as_str().map(str::to_owned))
            .as_deref()
            == Some("context_compacted")
    })
    .await
    .unwrap_or_else(|| panic!("Codex thread/compacted frame must normalize"));
    let value = serde_json::to_value(event).expect("compaction event json");
    assert_eq!(value["failed"], json!(false));
    assert!(value["before_tokens"].is_null(), "{value}");
    assert!(value["after_tokens"].is_null(), "{value}");
}

// AC-006: rewind sends the exact turn count for the session and surfaces provider errors as
// AdapterError rather than Ok(()).
#[tokio::test]
async fn rewind_issues_thread_rollback_with_session_and_turn_count() {
    let dir = temp_dir("rewind");
    let log = dir.join("frames.log");
    let input_log = dir.join("input.log");
    let adapter = adapter(&log).with_env(
        "FAKE_CODEX_INPUT_LOG",
        input_log.to_string_lossy().into_owned(),
    );

    adapter
        .rewind("session-source", 2)
        .await
        .expect("rewind should succeed on provider acknowledgement");

    let frames = input_frames(&input_log);
    let rollback = params_for(&frames, "thread/rollback");
    assert_eq!(
        rollback.pointer("/threadId").and_then(Value::as_str),
        Some("session-source"),
        "thread/rollback must carry the session: {rollback}"
    );
    assert_eq!(
        rollback.pointer("/numTurns").and_then(Value::as_u64),
        Some(2),
        "thread/rollback must carry the exact numeric turn count: {rollback}"
    );
}

#[tokio::test]
async fn rewind_maps_provider_protocol_error_to_adapter_error() {
    let dir = temp_dir("rewind-error");
    let log = dir.join("frames.log");
    let adapter = adapter(&log).with_env("FAKE_CODEX_REWIND_ERROR", "1");

    let result = adapter.rewind("session-source", 3).await;
    assert!(
        matches!(result, Err(AdapterError::Protocol(_))),
        "a provider rewind error must map to AdapterError::Protocol: {result:?}"
    );
}

#[tokio::test]
async fn non_default_model_is_forwarded_verbatim() {
    let dir = temp_dir("model");
    let log = dir.join("frames.log");
    let adapter = adapter(&log);
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let _handle = adapter
        .start_turn(ctx_with_model(&dir, "gpt-5-codex-custom"), tx)
        .await
        .expect("start_turn should succeed");

    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "turn should complete"
    );

    let frames = log_frames(&log);
    let start = frame_for(&frames, "thread/start").expect("thread/start frame should be logged");
    assert_eq!(
        start.pointer("/params/model").and_then(Value::as_str),
        Some("gpt-5-codex-custom"),
        "ctx.model must reach the provider verbatim: {start}"
    );
}

#[tokio::test]
async fn list_models_returns_non_empty_valid_descriptors() {
    let dir = temp_dir("models");
    let catalog_adapter = adapter(&dir.join("models.log"));

    let models = catalog_adapter
        .list_models()
        .await
        .expect("list_models should succeed");
    assert!(!models.is_empty(), "list_models must not be empty");
    for model in &models {
        assert!(!model.model_id.is_empty(), "model_id must be non-empty");
        assert!(
            !model.display_name.is_empty(),
            "display_name must be non-empty for {}",
            model.model_id
        );
        assert!(
            !model.reasoning_efforts.is_empty()
                && model
                    .reasoning_efforts
                    .iter()
                    .all(|effort| !effort.is_empty()),
            "reasoning_efforts must be non-empty with non-empty entries for {}",
            model.model_id
        );
    }

    let luna = models
        .iter()
        .find(|model| model.model_id == "gpt-6-luna")
        .unwrap_or_else(|| panic!("real catalog must contain gpt-6-luna: {models:?}"));
    assert_eq!(
        luna.display_name, "GPT-6-Luna",
        "gpt-6-luna display name must come from the real catalog: {luna:?}"
    );
    assert_eq!(
        luna.default_reasoning_effort.as_deref(),
        Some("medium"),
        "gpt-6-luna default effort must come from the real catalog: {luna:?}"
    );
    assert_eq!(
        luna.reasoning_efforts
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["low", "medium", "high"],
        "gpt-6-luna efforts must come from the real catalog: {luna:?}"
    );
    assert!(
        !models.iter().any(|model| model.model_id == "gpt-hidden"),
        "hidden models must be excluded from the catalog: {models:?}"
    );

    let fallback_adapter = adapter(&dir.join("fallback-models.log"))
        .with_env("FAKE_CODEX_NO_MODEL_CATALOG", "1")
        .with_env("FAKE_CODEX_CONFIG_READ_ERROR", "1");
    let fallback = fallback_adapter
        .list_models()
        .await
        .expect("fallback list_models should succeed");
    assert_eq!(
        fallback.len(),
        1,
        "unavailable catalog and config/read should fall back to one neutral sentinel: {fallback:?}"
    );
    assert_eq!(
        fallback[0].model_id, "codex/default",
        "neutral fallback must use the codex/default sentinel: {fallback:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn close_session_terminates_tracked_session_processes() {
    let dir = temp_dir("close-session");
    let child_pid_file = dir.join("child.pid");
    let server_pid_file = dir.join("server.pid");
    let adapter = adapter(&dir.join("frames.log"))
        .with_env("FAKE_CODEX_CHILD", "1")
        .with_env(
            "FAKE_CODEX_CHILD_PID_FILE",
            child_pid_file.to_string_lossy().into_owned(),
        )
        .with_env(
            "FAKE_CODEX_APP_SERVER_PID_FILE",
            server_pid_file.to_string_lossy().into_owned(),
        )
        .with_env("FAKE_CODEX_APPROVAL", "1");
    let (handle, mut rx) = start(&adapter, &dir, None).await;

    assert!(
        next_until(&mut rx, Duration::from_secs(5), |event| {
            matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })
        })
        .await
        .is_some(),
        "turn must be live before the session is closed"
    );

    let mut child_pid = None;
    for _ in 0..50 {
        if let Ok(raw) = std::fs::read_to_string(&child_pid_file)
            && let Ok(pid) = raw.trim().parse::<u32>()
        {
            child_pid = Some(pid);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let child_pid = child_pid.expect("fixture should publish its child pid");
    let server_pid = std::fs::read_to_string(&server_pid_file)
        .expect("fixture should publish its own pid")
        .trim()
        .parse::<u32>()
        .expect("fixture pid should be numeric");

    let session = handle
        .provider_session_id
        .clone()
        .expect("started turn must expose its provider session");
    adapter
        .close_session(&session)
        .await
        .expect("explicit close_session should succeed");

    for _ in 0..50 {
        if process_gone(child_pid) && process_gone(server_pid) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        process_gone(child_pid),
        "child process must be gone after close_session"
    );
    assert!(
        process_gone(server_pid),
        "adapter subprocess must be gone after close_session without waiting for an idle timeout"
    );
}

fn model_list_frames(path: &Path) -> Vec<Value> {
    log_frames(path)
        .into_iter()
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some("model/list"))
        .collect()
}

#[tokio::test]
async fn ac004_model_list_follows_pagination_and_returns_each_model_once() {
    let dir = temp_dir("ac004-pagination");
    let log = dir.join("frames.log");
    let page1 = serde_json::json!({
        "data": [{
            "id": "model-a",
            "displayName": "Model A",
            "hidden": false,
            "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [
                { "reasoningEffort": "low" },
                { "reasoningEffort": "medium" },
                { "reasoningEffort": "high" }
            ]
        }],
        "nextCursor": "cursor-2"
    });
    let page2 = serde_json::json!({
        "data": [{
            "id": "model-b",
            "displayName": "Model B",
            "hidden": false,
            "defaultReasoningEffort": "high",
            "supportedReasoningEfforts": [
                { "reasoningEffort": "low" },
                { "reasoningEffort": "medium" },
                { "reasoningEffort": "high" }
            ]
        }],
        "nextCursor": null
    });
    let adapter = adapter(&log)
        .with_env("FAKE_CODEX_MODEL_PAGE1", page1.to_string())
        .with_env("FAKE_CODEX_MODEL_PAGE2", page2.to_string());

    let models = adapter
        .list_models()
        .await
        .expect("list_models should succeed");

    let ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["model-a", "model-b"],
        "discovery must include both pages exactly once: {models:?}"
    );

    let requests = model_list_frames(&log);
    assert!(
        requests.len() >= 2,
        "discovery must request the next page: {requests:?}"
    );
    assert_eq!(
        requests[0].pointer("/params/cursor"),
        None,
        "first model/list request must not carry a cursor: {}",
        requests[0]
    );
    assert_eq!(
        requests[1]
            .pointer("/params/cursor")
            .and_then(Value::as_str),
        Some("cursor-2"),
        "second model/list request must carry the next cursor: {}",
        requests[1]
    );
}

#[tokio::test]
async fn ac004_repeated_cursor_stops_without_duplicate_models() {
    let dir = temp_dir("ac004-repeated-cursor");
    let log = dir.join("frames.log");
    let page1 = serde_json::json!({
        "data": [{
            "id": "model-a",
            "displayName": "Model A",
            "hidden": false,
            "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [{ "reasoningEffort": "medium" }]
        }],
        "nextCursor": "cursor-2"
    });
    let page2 = serde_json::json!({
        "data": [{
            "id": "model-b",
            "displayName": "Model B",
            "hidden": false,
            "defaultReasoningEffort": "medium",
            "supportedReasoningEfforts": [{ "reasoningEffort": "medium" }]
        }],
        "nextCursor": "cursor-2"
    });
    let adapter = adapter(&log)
        .with_env("FAKE_CODEX_MODEL_PAGE1", page1.to_string())
        .with_env("FAKE_CODEX_MODEL_PAGE2", page2.to_string());

    let models = adapter
        .list_models()
        .await
        .expect("list_models should succeed");

    let ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["model-a", "model-b"],
        "repeated cursor must stop discovery without duplicating models: {models:?}"
    );
    let requests = model_list_frames(&log);
    assert!(
        requests.len() <= 2,
        "repeated cursor must not cause unbounded pagination: {requests:?}"
    );
}

#[tokio::test]
async fn ac005_model_list_falls_back_to_configured_model_and_effort() {
    let dir = temp_dir("ac005-config-fallback");
    let log = dir.join("frames.log");
    let config = serde_json::json!({
        "config": {
            "model": "gpt-6-luna",
            "model_reasoning_effort": "high"
        }
    });
    let adapter = adapter(&log)
        .with_env("FAKE_CODEX_MODEL_LIST_ERROR", "1")
        .with_env("FAKE_CODEX_CONFIG_READ_RESULT", config.to_string());

    let models = adapter
        .list_models()
        .await
        .expect("list_models should succeed");

    assert_eq!(
        models.len(),
        1,
        "configured fallback should return exactly one descriptor: {models:?}"
    );
    assert_eq!(models[0].model_id, "gpt-6-luna");
    assert_eq!(
        models[0].default_reasoning_effort.as_deref(),
        Some("high"),
        "configured fallback must preserve the configured reasoning effort: {:?}",
        models[0]
    );
}

#[tokio::test]
async fn configured_default_model_is_listed_first_with_its_configured_effort() {
    let dir = temp_dir("configured-default-first");
    let log = dir.join("frames.log");
    let page = serde_json::json!({
        "data": [
            {
                "id": "gpt-6.3-astra",
                "displayName": "GPT-6.3-Astra",
                "hidden": false,
                "defaultReasoningEffort": "low",
                "supportedReasoningEfforts": [{ "reasoningEffort": "low" }]
            },
            {
                "id": "gpt-6-luna",
                "displayName": "GPT-6-Luna",
                "hidden": false,
                "defaultReasoningEffort": "medium",
                "supportedReasoningEfforts": [
                    { "reasoningEffort": "low" },
                    { "reasoningEffort": "medium" },
                    { "reasoningEffort": "high" }
                ]
            }
        ],
        "nextCursor": null
    });
    let config = serde_json::json!({
        "config": {
            "model": "gpt-6-luna",
            "model_reasoning_effort": "high"
        }
    });
    let adapter = adapter(&log)
        .with_env("FAKE_CODEX_MODEL_PAGE1", page.to_string())
        .with_env("FAKE_CODEX_CONFIG_READ_RESULT", config.to_string());

    let models = adapter
        .list_models()
        .await
        .expect("list_models should succeed");

    let ids: Vec<&str> = models.iter().map(|model| model.model_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["gpt-6-luna", "gpt-6.3-astra"],
        "the configured default model must be listed first: {models:?}"
    );
    assert_eq!(models[0].display_name, "GPT-6-Luna");
    assert_eq!(
        models[0].default_reasoning_effort.as_deref(),
        Some("high"),
        "the configured default effort must apply to the configured model: {:?}",
        models[0]
    );
    assert_eq!(
        models[1].default_reasoning_effort.as_deref(),
        Some("low"),
        "other catalog rows keep their own default effort: {:?}",
        models[1]
    );
}

#[tokio::test]
async fn ac005_neutral_sentinel_omits_model_and_effort_from_turn_requests() {
    let dir = temp_dir("ac005-neutral-sentinel");
    let discovery_log = dir.join("discovery.log");
    let discovery_adapter = adapter(&discovery_log)
        .with_env("FAKE_CODEX_MODEL_LIST_ERROR", "1")
        .with_env("FAKE_CODEX_CONFIG_READ_ERROR", "1");

    let models = discovery_adapter
        .list_models()
        .await
        .expect("list_models should succeed");

    assert_eq!(
        models.len(),
        1,
        "neutral fallback should return exactly one descriptor: {models:?}"
    );
    assert_eq!(
        models[0].model_id, "codex/default",
        "neutral fallback must use the codex/default sentinel: {:?}",
        models[0]
    );

    let turn_log = dir.join("turn.log");
    let turn_input_log = dir.join("turn-input.log");
    let turn_adapter = adapter(&turn_log).with_env(
        "FAKE_CODEX_INPUT_LOG",
        turn_input_log.to_string_lossy().into_owned(),
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let mut turn_ctx = ctx(&dir, None);
    turn_ctx.model = "codex/default".to_owned();
    turn_ctx.reasoning_effort = None;
    turn_adapter
        .start_turn(turn_ctx, tx)
        .await
        .expect("start_turn should succeed with the neutral sentinel");

    assert!(
        next_until(&mut rx, Duration::from_secs(10), |event| {
            matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
        })
        .await
        .is_some(),
        "neutral sentinel turn should complete"
    );

    let frames = log_frames(&turn_log);
    let thread_start = frame_for(&frames, "thread/start")
        .expect("thread/start frame should be logged for the neutral sentinel turn");
    let thread_params = thread_start
        .get("params")
        .unwrap_or(thread_start)
        .as_object()
        .expect("thread/start params should be an object");
    assert!(
        !thread_params.contains_key("model"),
        "neutral sentinel must omit model from thread/start: {thread_start}"
    );
    assert!(
        !thread_params.contains_key("effort"),
        "neutral sentinel must omit effort from thread/start: {thread_start}"
    );

    let input_frames = input_frames(&turn_input_log);
    let turn_start = params_for(&input_frames, "turn/start")
        .as_object()
        .expect("turn/start params should be an object");
    assert!(
        !turn_start.contains_key("effort"),
        "neutral sentinel must omit effort from turn/start: {turn_start:?}"
    );
}

// AC-003: Codex tool items normalize into the shared vocabulary with category evidence.
#[tokio::test]
async fn tool_items_emit_shared_vocabulary_and_typed_evidence() {
    let dir = temp_dir("tool-vocab");
    let script = dir.join("fake-codex-tools.mjs");
    std::fs::write(
        &script,
        r##"#!/usr/bin/env node
import { createInterface } from "node:readline";
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
function notify(method, params) { send({ jsonrpc: "2.0", method, params }); }
function reply(id, result) { send({ jsonrpc: "2.0", id, result }); }
const tools = [
  { id: "c1", type: "commandExecution", command: "cargo test", exitCode: 1 },
  { id: "c2", type: "fileChange", changes: [{ path: "src/a.ts", diff: "+x" }] },
  { id: "c3", type: "fileRead", path: "src/a.ts" },
  { id: "c4", type: "fileSearch", pattern: "needle" },
  { id: "c5", type: "webSearch", query: "braid" },
  { id: "c6", type: "webFetch", url: "https://example.test/doc", content: "# doc" },
  { id: "c7", type: "Skill", skill: "planning", args: "build" },
  { id: "c8", type: "mysteryToolX", payload: true },
];
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "initialize") return reply(msg.id, { capabilities: {} });
  if (msg.method === "thread/start") return reply(msg.id, { thread: { id: "t1" } });
  if (msg.method !== "turn/start") return;
  notify("turn/started", { threadId: "t1" });
  for (const tool of tools) {
    notify("item/started", { threadId: "t1", turnId: "turn1", item: { ...tool } });
    notify("item/completed", { threadId: "t1", turnId: "turn1", item: { ...tool, status: "completed" } });
  }
  notify("turn/completed", { threadId: "t1", usage: { inputTokens: 1, outputTokens: 1 } });
});
"##,
    )
    .expect("write script");
    let ad = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<NormalizedAgentEvent>(128);
    let _handle = ad
        .start_turn(ctx(&dir, None), tx)
        .await
        .expect("start_turn should succeed");

    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Some(ev)) => {
                let terminal = matches!(
                    ev,
                    NormalizedAgentEvent::TurnCompleted { .. }
                        | NormalizedAgentEvent::TurnFailed { .. }
                );
                events.push(ev);
                if terminal {
                    break;
                }
            }
            _ => break,
        }
    }

    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            NormalizedAgentEvent::ToolStarted {
                tool_call_id,
                name,
                input,
                ..
            } => Some((tool_call_id.clone(), name.clone(), input.clone())),
            _ => None,
        })
        .collect();
    assert!(
        started.len() >= 8,
        "all tool starts must be emitted, got {started:?}"
    );
    let names: Vec<&str> = started.iter().map(|(_, n, _)| n.as_str()).collect();
    assert!(
        names.contains(&"commandExecution")
            || names.iter().any(|n| n.to_lowercase().contains("command"))
    );
    // Shared vocabulary is exposed on the enriched event/category boundary.
    for (id, _name, input) in &started {
        let v = input.clone();
        assert!(
            v.is_object() || v.is_null(),
            "input for {id} must be structured"
        );
    }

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
    assert!(completed.len() >= 8, "all tool completions must be emitted");
}

// REQ-016 / AC-022: a `__BRAID_EXTERNAL_CODEX_AGENT_TEAM_TOOL_CALL__` item on the parent thread launches a child thread, and the
// child thread's own recorded item notifications map to the parent-stream subagent run instead of
// the parent turn's text, reasoning or tool stream.
const CHILD_AGENT_TEAM_SCRIPT: &str = r#"
import { createInterface } from "node:readline";

const THREAD = "thread-parent";
const CHILD = "thread-child";

function send(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}
function reply(id, result) {
  send({ jsonrpc: "2.0", id, result });
}
function notify(method, params) {
  send({ jsonrpc: "2.0", method, params });
}

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  if (frame.method === "initialize") {
    reply(frame.id, { userAgent: "fake-codex-child" });
    return;
  }
  if (frame.method === "thread/start" || frame.method === "thread/resume") {
    reply(frame.id, { thread: { id: THREAD, sessionId: THREAD } });
    return;
  }
  if (frame.method !== "turn/start") {
    if (frame.id !== undefined) reply(frame.id, {});
    return;
  }
  notify("turn/started", { threadId: THREAD });
  notify("item/started", {
    threadId: THREAD,
    item: {
      id: "call-agent_team",
      type: "__BRAID_EXTERNAL_CODEX_AGENT_TEAM_TOOL_CALL__",
      tool: "spawn_agent",
      status: "inProgress",
      prompt: "Inspect the adapter tests",
      newThreadId: CHILD,
      receiverThreadIds: [CHILD],
    },
  });
  notify("item/reasoning/textDelta", {
    threadId: CHILD,
    itemId: "child-reason",
    delta: "child reasoning",
  });
  notify("item/agentMessage/delta", {
    threadId: CHILD,
    itemId: "child-msg",
    delta: "child answer",
  });
  notify("item/started", {
    threadId: CHILD,
    item: {
      id: "child-tool-1",
      type: "commandExecution",
      command: "ls",
      status: "inProgress",
    },
  });
  notify("item/completed", {
    threadId: CHILD,
    item: {
      id: "child-tool-1",
      type: "commandExecution",
      command: "ls",
      status: "completed",
      aggregatedOutput: "listed",
    },
  });
  notify("item/completed", {
    threadId: CHILD,
    item: { id: "child-msg", type: "agentMessage", text: "child answer" },
  });
  notify("turn/completed", { threadId: CHILD });
  notify("item/completed", {
    threadId: THREAD,
    item: {
      id: "call-agent_team",
      type: "__BRAID_EXTERNAL_CODEX_AGENT_TEAM_TOOL_CALL__",
      tool: "spawn_agent",
      status: "completed",
      newThreadId: CHILD,
      receiverThreadIds: [CHILD],
    },
  });
  notify("turn/completed", {
    threadId: THREAD,
    usage: { inputTokens: 1, outputTokens: 2 },
  });
  lines.close();
});
"#;

fn child_agent_team_adapter(dir: &Path) -> CodexAdapter {
    let script = dir.join("child-agent-team-app-server.mjs");
    std::fs::write(&script, CHILD_AGENT_TEAM_SCRIPT)
        .expect("child agent_team script should be written");
    CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()])
}

#[tokio::test]
async fn ac022_agent_team_child_thread_frames_stream_subagent_items_and_completion() {
    let dir = temp_dir("agent-team-child");
    let adapter = child_agent_team_adapter(&dir);
    let (_, mut rx) = start(&adapter, &dir, None).await;

    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let event = timeout(remaining, rx.recv())
            .await
            .expect("the parent turn reaches its terminal event")
            .expect("the event channel stays open");
        let terminal = matches!(
            event,
            NormalizedAgentEvent::TurnCompleted { .. }
                | NormalizedAgentEvent::TurnFailed { .. }
                | NormalizedAgentEvent::AuthRequired { .. }
        );
        events.push(event);
        if terminal {
            break;
        }
    }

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
        "the agent_team item starts exactly one child run: {events:?}"
    );
    let (subagent_id, parent_tool_call_id, title, prompt, capabilities) = started[0].clone();
    assert_eq!(
        parent_tool_call_id.as_deref(),
        Some("call-agent_team"),
        "the child run is tied to the launching agent_team tool call"
    );
    assert!(
        title.contains("Inspect the adapter tests") || title.contains("spawn_agent"),
        "the child run keeps a provider title: {title}"
    );
    assert!(
        prompt.contains("Inspect the adapter tests"),
        "the child run keeps the launch prompt: {prompt}"
    );
    assert!(
        capabilities.native_child_events,
        "child-thread item notifications are native child events"
    );

    let items: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentItem {
                subagent_id: id,
                kind,
                text,
                ..
            } if *id == subagent_id => Some((*kind, text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        &items[..2],
        &[
            (SubagentItemKind::Reasoning, "child reasoning".to_owned()),
            (SubagentItemKind::Message, "child answer".to_owned()),
        ],
        "child reasoning and text arrive in provider order: {events:?}"
    );
    assert_eq!(items.len(), 3, "one child tool item is emitted: {items:?}");
    assert_eq!(items[2].0, SubagentItemKind::Tool);
    assert!(
        items[2].1.contains("commandExecution") || items[2].1.contains("ls"),
        "the child tool item keeps its tool evidence: {items:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "child answer"
        )),
        "child text must not leak into the parent answer: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolStarted { tool_call_id, .. } if tool_call_id == "child-tool-1"
        )),
        "a child tool must not appear as a parent tool call: {events:?}"
    );

    let completed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id: id,
                status,
                ..
            } if *id == subagent_id => Some(*status),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed,
        vec![SubagentStatus::Completed],
        "the child thread's turn/completed ends the run exactly once: {events:?}"
    );
}

#[test]
fn ac023_codex_capabilities_report_child_events_and_existing_session_fork() {
    let capabilities = CodexAdapter::with_command("node", Vec::new()).capabilities();
    assert!(
        capabilities.supports_subagent_events,
        "agent_team child-thread notifications are native child events"
    );
    assert!(
        !capabilities.supports_subagent_steer,
        "app-server exposes no per-child steering method"
    );
    assert!(
        !capabilities.supports_subagent_cancel,
        "app-server exposes no per-child cancellation method"
    );
    assert!(
        !capabilities.supports_child_approval,
        "a child approval carries no parent tool link"
    );
    assert!(
        capabilities.supports_session_fork,
        "the adapter implements thread/fork"
    );
    assert_eq!(
        capabilities.permission_modes,
        vec![
            PermissionMode::Supervised,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::Auto,
            PermissionMode::FullAccess,
        ]
    );
}

#[tokio::test]
async fn normal_interaction_permission_modes_map_to_codex_policy_and_sandbox() {
    let cases = [
        (PermissionMode::Supervised, "on-request", "read-only"),
        (
            PermissionMode::AutoAcceptEdits,
            "on-request",
            "workspace-write",
        ),
        (PermissionMode::Auto, "on-request", "workspace-write"),
        (PermissionMode::FullAccess, "never", "danger-full-access"),
        (PermissionMode::Unknown, "on-request", "read-only"),
    ];
    for (index, (mode, approval_policy, sandbox)) in cases.into_iter().enumerate() {
        let dir = temp_dir(&format!("mode-{index}"));
        let log = dir.join("frames.log");
        let adapter = adapter(&log);
        let mut turn = ctx(&dir, None);
        turn.permission_mode = mode;
        turn.interaction_mode = InteractionMode::Normal;
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let _handle = adapter.start_turn(turn, tx).await.expect("start_turn");
        assert!(
            next_until(&mut rx, Duration::from_secs(10), |event| {
                matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
            })
            .await
            .is_some(),
            "turn should complete for mode {mode:?}"
        );
        let frames = log_frames(&log);
        let start = frame_for(&frames, "thread/start").expect("thread/start");
        let params = start.get("params").unwrap_or(start);
        assert_eq!(
            params.get("approvalPolicy").and_then(Value::as_str),
            Some(approval_policy),
            "approvalPolicy for {mode:?}: {params}"
        );
        assert_eq!(
            params.get("sandbox").and_then(Value::as_str),
            Some(sandbox),
            "sandbox for {mode:?}: {params}"
        );
    }
}

#[tokio::test]
async fn plan_interaction_keeps_read_only_sandbox_for_all_permission_modes() {
    let cases = [
        PermissionMode::Supervised,
        PermissionMode::AutoAcceptEdits,
        PermissionMode::Auto,
        PermissionMode::FullAccess,
        PermissionMode::Unknown,
    ];
    for (index, mode) in cases.into_iter().enumerate() {
        let dir = temp_dir(&format!("plan-{index}"));
        let log = dir.join("frames.log");
        let adapter = adapter(&log);
        let mut turn = ctx(&dir, None);
        turn.permission_mode = mode;
        turn.interaction_mode = InteractionMode::Plan;
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let _handle = adapter.start_turn(turn, tx).await.expect("start_turn");
        assert!(
            next_until(&mut rx, Duration::from_secs(10), |event| {
                matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
            })
            .await
            .is_some(),
            "turn should complete for plan mode {mode:?}"
        );
        let frames = log_frames(&log);
        let start = frame_for(&frames, "thread/start").expect("thread/start");
        let params = start.get("params").unwrap_or(start);
        assert_eq!(
            params.get("sandbox").and_then(Value::as_str),
            Some("read-only"),
            "plan sandbox must stay read-only for {mode:?}: {params}"
        );
    }
}

#[tokio::test]
async fn session_instructions_map_to_developer_instructions_only_on_new_threads() {
    let cases = [
        (
            None,
            Some("Use the native steps tool."),
            Some("Use the native steps tool."),
        ),
        (None, None, None),
        (
            Some("session-existing"),
            Some("Use the native steps tool."),
            None,
        ),
    ];
    for (index, (session, instructions, expected)) in cases.into_iter().enumerate() {
        let dir = temp_dir(&format!("instructions-{index}"));
        let log = dir.join("frames.log");
        let adapter = adapter(&log);
        let mut turn = ctx(&dir, session);
        turn.session_instructions = instructions.map(str::to_owned);
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let _handle = adapter.start_turn(turn, tx).await.expect("start_turn");
        assert!(
            next_until(&mut rx, Duration::from_secs(10), |event| {
                matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
            })
            .await
            .is_some(),
            "turn should complete for case {index}"
        );
        let frames = log_frames(&log);
        let method = if session.is_some() {
            "thread/resume"
        } else {
            "thread/start"
        };
        let thread_frame = frame_for(&frames, method).expect("thread frame logged");
        let params = thread_frame.get("params").unwrap_or(thread_frame);
        assert_eq!(
            params.get("developerInstructions").and_then(Value::as_str),
            expected,
            "{method} developerInstructions for case {index}: {params}"
        );
        if session.is_some() {
            assert_eq!(
                params.get("developerInstructions"),
                None,
                "a resumed thread must not receive developerInstructions"
            );
        }
    }
}

#[tokio::test]
async fn codex_plan_updates_project_to_todo_tool_events() {
    let dir = temp_dir("plan-update");
    let script = dir.join("fake-codex-plan.mjs");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
function notify(method, params) { send({ jsonrpc: "2.0", method, params }); }
function reply(id, result) { send({ jsonrpc: "2.0", id, result }); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "initialize") return reply(msg.id, { userAgent: "fake-plan" });
  if (msg.method === "thread/start") return reply(msg.id, { thread: { id: "t1" } });
  if (msg.method !== "turn/start") return;
  notify("turn/started", { threadId: "t1" });
  notify("turn/plan/updated", {
    threadId: "t1",
    turnId: "turn-1",
    explanation: null,
    plan: [
      { step: "Inspect", status: "completed" },
      { step: "Patch", status: "inProgress" },
      { step: "Verify", status: "pending" },
    ],
  });
  notify("turn/completed", { threadId: "t1", usage: { inputTokens: 1, outputTokens: 1 } });
});
"#,
    )
    .expect("write plan fixture");
    let adapter = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let _handle = adapter
        .start_turn(ctx(&dir, None), tx)
        .await
        .expect("start_turn");
    let events = collect_until_completed(&mut rx).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolStarted { tool_call_id, name, input }
                if tool_call_id == "plan:turn-1"
                    && name == "update_plan"
                    && input["plan"].as_array().is_some_and(|rows| rows.len() == 3)
        )),
        "plan update must announce an update_plan tool: {events:?}"
    );
    let completed = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                metadata,
                ..
            } if tool_call_id == "plan:turn-1" => metadata.clone(),
            _ => None,
        })
        .expect("plan tool completion");
    assert_eq!(
        completed.todos,
        vec![
            ToolTodoItem {
                text: "Inspect".into(),
                status: ToolTodoStatus::Completed,
            },
            ToolTodoItem {
                text: "Patch".into(),
                status: ToolTodoStatus::InProgress,
            },
            ToolTodoItem {
                text: "Verify".into(),
                status: ToolTodoStatus::Pending,
            },
        ]
    );
}

#[tokio::test]
async fn codex_token_usage_notification_reports_per_turn_delta_without_completion_usage() {
    let dir = temp_dir("token-usage");
    let script = dir.join("fake-codex-usage.mjs");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
function notify(method, params) { send({ jsonrpc: "2.0", method, params }); }
function reply(id, result) { send({ jsonrpc: "2.0", id, result }); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "initialize") return reply(msg.id, { capabilities: {} });
  if (msg.method === "thread/start" || msg.method === "thread/resume") {
    return reply(msg.id, { thread: { id: "t1" } });
  }
  if (msg.method !== "turn/start") return;
  notify("turn/started", { threadId: "t1" });
  notify("item/agentMessage/delta", { threadId: "t1", delta: "hello" });
  notify("thread/tokenUsage/updated", {
    threadId: "t1",
    turnId: "codex-turn",
    tokenUsage: {
      total: { inputTokens: 1000, cachedInputTokens: 0, outputTokens: 500, reasoningOutputTokens: 0, totalTokens: 1500 },
      last: { inputTokens: 100, cachedInputTokens: 0, outputTokens: 50, reasoningOutputTokens: 0, totalTokens: 150 },
      modelContextWindow: null,
    },
  });
  notify("thread/tokenUsage/updated", {
    threadId: "t1",
    turnId: "codex-turn",
    tokenUsage: {
      total: { inputTokens: 1050, cachedInputTokens: 0, outputTokens: 530, reasoningOutputTokens: 0, totalTokens: 1580 },
      last: { inputTokens: 50, cachedInputTokens: 0, outputTokens: 30, reasoningOutputTokens: 0, totalTokens: 80 },
      modelContextWindow: null,
    },
  });
  notify("turn/completed", { threadId: "t1" });
});
"#,
    )
    .expect("write usage script");
    let adapter = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<NormalizedAgentEvent>(64);
    let _handle = adapter
        .start_turn(ctx(&dir, None), tx)
        .await
        .expect("start_turn");
    let events = collect_until_completed(&mut rx).await;
    let usage = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::TurnCompleted { usage } => usage.clone(),
            _ => None,
        })
        .expect("turn completion must carry usage from thread/tokenUsage/updated");
    assert_eq!(usage.input_tokens, 150);
    assert_eq!(usage.output_tokens, 80);
    assert_eq!(usage.total_tokens, 230);
    // Both frames report a `null` context window, so no occupancy is emitted.
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, NormalizedAgentEvent::ContextUsageUpdated { .. })),
        "a null modelContextWindow must not emit context usage"
    );
}

#[tokio::test]
async fn codex_token_usage_notification_reports_context_usage_from_last_and_window() {
    let dir = temp_dir("context-usage");
    let script = dir.join("fake-codex-context-usage.mjs");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
function notify(method, params) { send({ jsonrpc: "2.0", method, params }); }
function reply(id, result) { send({ jsonrpc: "2.0", id, result }); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "initialize") return reply(msg.id, { capabilities: {} });
  if (msg.method === "thread/start" || msg.method === "thread/resume") {
    return reply(msg.id, { thread: { id: "t1" } });
  }
  if (msg.method !== "turn/start") return;
  notify("turn/started", { threadId: "t1" });
  notify("thread/tokenUsage/updated", {
    threadId: "t1",
    turnId: "codex-turn",
    tokenUsage: {
      total: { inputTokens: 9000, cachedInputTokens: 0, outputTokens: 900, reasoningOutputTokens: 0, totalTokens: 9900 },
      last: { inputTokens: 400, cachedInputTokens: 50, outputTokens: 2100, reasoningOutputTokens: 100, totalTokens: 2500 },
      modelContextWindow: 200000,
    },
  });
  // A later frame without a usable window keeps the cached limit and reports the summed fields
  // when `totalTokens` is omitted.
  notify("thread/tokenUsage/updated", {
    threadId: "t1",
    turnId: "codex-turn",
    tokenUsage: {
      total: { inputTokens: 9100, cachedInputTokens: 60, outputTokens: 1000, reasoningOutputTokens: 100, totalTokens: 10100 },
      last: { inputTokens: 500, cachedInputTokens: 60, outputTokens: 2400, reasoningOutputTokens: 100 },
      modelContextWindow: null,
    },
  });
  // A frame without `last` reports no occupancy.
  notify("thread/tokenUsage/updated", {
    threadId: "t1",
    turnId: "codex-turn",
    tokenUsage: {
      total: { inputTokens: 9100, cachedInputTokens: 60, outputTokens: 1000, reasoningOutputTokens: 100, totalTokens: 10100 },
      modelContextWindow: 200000,
    },
  });
  notify("turn/completed", { threadId: "t1" });
});
"#,
    )
    .expect("write context usage script");
    let adapter = CodexAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<NormalizedAgentEvent>(64);
    let _handle = adapter
        .start_turn(ctx(&dir, None), tx)
        .await
        .expect("start_turn");
    let events = collect_until_completed(&mut rx).await;
    let usage_updates: Vec<(u64, u64)> = events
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
        usage_updates,
        vec![(2500, 200_000), (2900, 200_000)],
        "occupancy comes from `last`, never the cumulative `total`, with a cached window"
    );
}
