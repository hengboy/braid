//! Behavior tests for the Track A Claude CLI adapter against a real fake subprocess.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use braid_adapters::claude_cli::ClaudeCliAdapter;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ResolvedAttachment, SteerInput,
    TurnContext, UserInputAnswers,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, BackgroundTaskStatus, BackgroundTaskSummary,
    InteractionMode, PermissionMode, SubagentItemKind, SubagentStatus, UserMessage,
};
use braid_protocol::host::ProviderHealthStatus;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// One permission/interaction pair and the CLI flags it must produce:
/// `(permission, interaction, --permission-mode value, host prompts, dangerous skip, allow dangerous skip)`.
type ModeCase = (
    PermissionMode,
    InteractionMode,
    Option<&'static str>,
    bool,
    bool,
    bool,
);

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
        env: Vec::new(),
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

fn adapter(log: &Path) -> ClaudeCliAdapter {
    ClaudeCliAdapter::with_command("node", vec![fixture().to_string_lossy().into_owned()])
        .with_env("FAKE_CLAUDE_LOG", log.to_string_lossy())
}

/// Writes a temporary copy of the fake CLI that emits one successful `compact_boundary` system
/// frame after init. The checked-in fixture stays untouched.
fn compaction_fixture(dir: &Path) -> PathBuf {
    let source = std::fs::read_to_string(fixture()).expect("read fake claude cli");
    let anchor = r#"  emit({ type: "system", subtype: "init", session_id: SESSION, model: "claude-fake" });"#;
    assert!(source.contains(anchor), "fixture init anchor changed");
    let patched = source.replace(
        anchor,
        &format!(
            "{anchor}\n  emit({{\"type\":\"system\",\"subtype\":\"compact_boundary\",\
             \"compact_metadata\":{{\"trigger\":\"auto\",\"pre_tokens\":120000,\
             \"post_tokens\":24000}}}});"
        ),
    );
    let path = dir.join("fake_claude_compaction.mjs");
    std::fs::write(&path, patched).expect("write compaction fixture");
    path
}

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

/// The standard base64 encoding of the eight-byte PNG signature below.
const PNG_BYTES: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
const PNG_BASE64: &str = "iVBORw0KGgo=";

/// Writes one PNG and one text blob and resolves them through the public port type.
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

fn first_input_content(lines: &[Value]) -> Vec<Value> {
    lines
        .iter()
        .find_map(|entry| {
            entry
                .get("input_frame")
                .and_then(|frame| frame.get("message"))
                .and_then(|message| message.get("content"))
                .and_then(Value::as_array)
        })
        .cloned()
        .unwrap_or_else(|| panic!("no stream-json user input was recorded: {lines:?}"))
}

/// The content of the last recorded user frame, i.e. the steering input of a running turn.
fn last_input_content(lines: &[Value]) -> Vec<Value> {
    lines
        .iter()
        .filter_map(|entry| {
            entry
                .get("input_frame")
                .and_then(|frame| frame.get("message"))
                .and_then(|message| message.get("content"))
                .and_then(Value::as_array)
        })
        .next_back()
        .cloned()
        .unwrap_or_else(|| panic!("no steering user input was recorded: {lines:?}"))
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

fn count_arg(argv: &[String], arg: &str) -> usize {
    argv.iter().filter(|value| value.as_str() == arg).count()
}

fn count_pair(argv: &[String], flag: &str, value: &str) -> usize {
    argv.windows(2)
        .filter(|pair| pair[0] == flag && pair[1] == value)
        .count()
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
async fn model_discovery_isolates_user_hooks_with_bare() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("discovery-bare.log");
    let models = adapter(&log).list_models().await.expect("list models");
    assert!(!models.is_empty(), "model list must not be empty");

    let lines = log_lines(&log);
    let argv = argv_of(&lines);
    assert!(
        has_arg(&argv, "--bare"),
        "catalog discovery must keep user hooks and plugins out with --bare: {argv:?}"
    );
    assert!(
        has_arg(&argv, "--output-format") && has_arg(&argv, "stream-json"),
        "discovery still reads the catalog over stream-json: {argv:?}"
    );
    assert!(
        !argv
            .iter()
            .any(|arg| arg.to_ascii_lowercase().contains("hook")),
        "discovery must not configure provider hooks: {argv:?}"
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
            NormalizedAgentEvent::TextDelta { text, .. } if text.contains("hello from claude fake")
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

// AC-014: PNG bytes are inlined as a base64 Anthropic image block and the text file travels as
// local-path metadata in the stream-json user input.
#[tokio::test]
async fn start_turn_inlines_png_as_base64_and_forwards_text_path_metadata() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("attachments.log");
    let (attachments, _png_path, text_path) = resolved_attachments(dir.path());
    let mut turn_ctx = ctx(dir.path(), None);
    turn_ctx.resolved_attachments = attachments;

    let (tx, mut rx) = mpsc::channel(64);
    adapter(&log)
        .start_turn(turn_ctx, tx)
        .await
        .expect("start_turn with attachments should succeed");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete: {events:?}"
    );

    let content = first_input_content(&log_lines(&log));
    let images: Vec<&Value> = content
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("image"))
        .collect();
    assert_eq!(images.len(), 1, "one image block expected: {content:?}");
    assert_eq!(
        images[0].pointer("/source/type").and_then(Value::as_str),
        Some("base64"),
        "image source must be base64: {}",
        images[0]
    );
    assert_eq!(
        images[0]
            .pointer("/source/media_type")
            .and_then(Value::as_str),
        Some("image/png"),
        "image media type must be preserved: {}",
        images[0]
    );
    assert_eq!(
        images[0].pointer("/source/data").and_then(Value::as_str),
        Some(PNG_BASE64),
        "image data must be the standard base64 of the file bytes: {}",
        images[0]
    );

    let text_parts: Vec<&Value> = content
        .iter()
        .filter(|part| has_string_value(part, &text_path.to_string_lossy()))
        .collect();
    assert_eq!(
        text_parts.len(),
        1,
        "the text file must appear once as path metadata: {content:?}"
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
    // Startup and init-frame latency count against the streaming silence clock, so the
    // watchdog budget carries a startup margin; the wait below still exceeds that budget.
    let cli = adapter(&log)
        .with_env("FAKE_CLAUDE_APPROVAL", "1")
        .with_streaming_timeout(Duration::from_millis(2000));
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start approval turn");

    let mut approval = None;
    tokio::time::timeout(Duration::from_secs(5), async {
        while approval.is_none() {
            match rx.recv().await {
                Some(event @ NormalizedAgentEvent::ApprovalRequested { .. }) => {
                    approval = Some(event)
                }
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

    tokio::time::sleep(Duration::from_millis(2300)).await;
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

// REQ-014 / AC-019 answer path: an answered decision keeps its single answer text on the control
// response, so the Claude CLI user-input path does not regress.
#[tokio::test]
async fn answered_decision_keeps_the_single_answer_text_on_the_control_response() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("user-input.log");
    let cli = adapter(&log).with_env("FAKE_CLAUDE_APPROVAL", "1");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start answered turn");

    let request_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested { request_id, .. }) => {
                    break request_id;
                }
                Some(_) => {}
                None => panic!("event stream closed before the approval request"),
            }
        }
    })
    .await
    .expect("approval request should arrive");

    cli.respond_approval(
        &handle,
        &request_id,
        ApprovalDecision {
            outcome: ApprovalOutcome::Answered,
            answer: Some("Use the staging branch".to_owned()),
            ..Default::default()
        },
    )
    .await
    .expect("respond with the answer");

    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn did not complete after the answer: {events:?}"
    );

    let response = log_lines(&log)
        .into_iter()
        .find(|entry| entry.get("type").and_then(Value::as_str) == Some("control_response"))
        .expect("control_response should be logged");
    assert!(
        has_string_value(&response, "Use the staging branch"),
        "the submitted answer text must reach the CLI: {response}"
    );
    assert!(
        has_string_value(&response, "allow"),
        "an answered decision allows the request: {response}"
    );
}

#[tokio::test]
async fn ask_user_question_returns_ordered_answers_in_updated_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("question.log");
    let cli = adapter(&log).with_env("FAKE_CLAUDE_QUESTION", "1");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start question turn");

    let (request_id, kind, request) = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested {
                    request_id,
                    kind,
                    request,
                }) => break (request_id, kind, request),
                Some(_) => {}
                None => panic!("event stream closed before the question request"),
            }
        }
    })
    .await
    .expect("question request should arrive");
    assert_eq!(request_id, "req-q");
    assert_eq!(kind, ApprovalKind::UserInputQuestion);
    assert_eq!(
        request.payload["questions"][0]["question"],
        json!("Which scope should this use?"),
        "the question payload must carry the CLI's questions: {request:?}"
    );

    cli.respond_user_input(
        &handle,
        "req-q",
        UserInputAnswers {
            answers: vec!["Both".into(), "release".into()],
            groups: vec![vec!["Both".into(), "One".into()], vec!["release".into()]],
        },
    )
    .await
    .expect("respond_user_input should succeed");

    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn did not complete after the question answer: {events:?}"
    );

    let response = log_lines(&log)
        .into_iter()
        .find(|entry| entry.get("type").and_then(Value::as_str) == Some("control_response"))
        .expect("control_response should be logged");
    assert_eq!(
        response.pointer("/response/response/updatedInput/answers"),
        Some(&json!({
            "Which scope should this use?": ["Both", "One"],
            "What should it be called?": "release",
        })),
        "the answers must be keyed by the CLI's own question text: {response}"
    );
    assert_eq!(
        response.pointer("/response/response/updatedInput/questions/0/question"),
        Some(&json!("Which scope should this use?")),
        "the original questions must be replayed with the answers: {response}"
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
                Some(NormalizedAgentEvent::TextDelta { text, .. }) if text.contains("adjust") => {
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

// AC-014: steering a running turn inlines the PNG as a base64 Anthropic image block and forwards
// the text file as local-path metadata in the second stream-json user input.
#[tokio::test]
async fn steer_turn_inlines_png_as_base64_and_forwards_text_path_metadata() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("steer-attachments.log");
    let (attachments, _png_path, text_path) = resolved_attachments(dir.path());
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
                text: "look at these".to_owned(),
                resolved_attachments: attachments,
                ..Default::default()
            },
        )
        .await
        .expect("steer turn with attachments");
    assert!(ack.accepted, "steer should be accepted");

    let mut saw_steered = false;
    let mut completions = 0;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !(saw_steered && completions >= 1) {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TextDelta { text, .. })
                    if text.contains("look at these") =>
                {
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

    let content = last_input_content(&log_lines(&log));
    let images: Vec<&Value> = content
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("image"))
        .collect();
    assert_eq!(images.len(), 1, "one image block expected: {content:?}");
    assert_eq!(
        images[0].pointer("/source/type").and_then(Value::as_str),
        Some("base64"),
        "image source must be base64: {}",
        images[0]
    );
    assert_eq!(
        images[0]
            .pointer("/source/media_type")
            .and_then(Value::as_str),
        Some("image/png"),
        "image media type must be preserved: {}",
        images[0]
    );
    assert_eq!(
        images[0].pointer("/source/data").and_then(Value::as_str),
        Some(PNG_BASE64),
        "image data must be the standard base64 of the file bytes: {}",
        images[0]
    );

    let text_parts: Vec<&Value> = content
        .iter()
        .filter(|part| has_string_value(part, &text_path.to_string_lossy()))
        .collect();
    assert_eq!(
        text_parts.len(),
        1,
        "the text file must appear once as path metadata: {content:?}"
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
        .with_env(
            "FAKE_CLAUDE_CHILD_PID_FILE",
            child_pid_file.to_string_lossy(),
        )
        // Keep the turn open: a fixture that finishes on its own can emit a legitimate
        // TurnCompleted after the pre-cancel drain, which would turn this cancellation test
        // into a race with the provider instead of a check that cancel never completes a turn.
        .with_env("FAKE_CLAUDE_STAGE", "tool");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start cancel turn");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if child_pid_file.exists()
                && log_lines(&log)
                    .iter()
                    .any(|entry| entry.get("pid").is_some())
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

#[tokio::test]
async fn base_flags_appear_once_on_every_started_turn() {
    for session in [None, Some("session-base-flags")] {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir
            .path()
            .join(format!("base-{}.log", session.unwrap_or("fresh")));
        let (tx, mut rx) = mpsc::channel(64);
        adapter(&log)
            .start_turn(ctx(dir.path(), session), tx)
            .await
            .expect("start base-flags turn");
        let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
        let argv = argv_of(&log_lines(&log));
        for flag in ["-p", "--verbose", "--permission-prompt-tool"] {
            assert_eq!(count_arg(&argv, flag), 1, "{flag} count in {argv:?}");
        }
        assert_eq!(count_arg(&argv, "stdio"), 1, "stdio count in {argv:?}");
        assert_eq!(
            count_pair(&argv, "--output-format", "stream-json"),
            1,
            "output-format count in {argv:?}"
        );
        assert_eq!(
            count_pair(&argv, "--input-format", "stream-json"),
            1,
            "input-format count in {argv:?}"
        );
    }
}

#[tokio::test]
async fn all_four_permission_and_interaction_pairs_map_exactly() {
    let cases: [ModeCase; 4] = [
        (
            PermissionMode::Supervised,
            InteractionMode::Normal,
            Some("manual"),
            true,
            false,
            false,
        ),
        (
            PermissionMode::Supervised,
            InteractionMode::Plan,
            Some("plan"),
            true,
            false,
            false,
        ),
        (
            PermissionMode::FullAccess,
            InteractionMode::Plan,
            Some("plan"),
            false,
            false,
            true,
        ),
        (
            PermissionMode::FullAccess,
            InteractionMode::Normal,
            None,
            false,
            true,
            false,
        ),
    ];
    let mut problems = Vec::new();
    for (index, (permission, interaction, mode_value, host_prompts, dangerous, allow_dangerous)) in
        cases.into_iter().enumerate()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join(format!("modes-{index}.log"));
        let mut turn_ctx = ctx(dir.path(), None);
        turn_ctx.permission_mode = permission;
        turn_ctx.interaction_mode = interaction;
        let (tx, mut rx) = mpsc::channel(64);
        adapter(&log)
            .start_turn(turn_ctx, tx)
            .await
            .expect("start orthogonal-mode turn");
        let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
        let argv = argv_of(&log_lines(&log));
        match mode_value {
            Some(expected)
                if value_after(&argv, "--permission-mode").as_deref() != Some(expected) =>
            {
                problems.push(format!("case {index} mode expected {expected:?}: {argv:?}"));
            }
            None if has_arg(&argv, "--permission-mode") => {
                problems.push(format!("case {index} has unexpected mode flag: {argv:?}"));
            }
            _ => {}
        }
        if value_after(&argv, "--permission-prompts").as_deref() != host_prompts.then_some("host") {
            problems.push(format!("case {index} host prompts: {argv:?}"));
        }
        if has_arg(&argv, "--dangerously-skip-permissions") != dangerous {
            problems.push(format!("case {index} dangerous skip: {argv:?}"));
        }
        if has_arg(&argv, "--allow-dangerously-skip-permissions") != allow_dangerous {
            problems.push(format!("case {index} allow dangerous skip: {argv:?}"));
        }
    }
    assert!(
        problems.is_empty(),
        "orthogonal flag mismatches:\n{}",
        problems.join("\n")
    );
}

#[tokio::test]
async fn selection_flags_follow_context_model_and_effort() {
    let cases: [(&str, Option<&str>, Option<&str>); 3] = [
        ("claude-opus-4-1-custom", Some("high"), Some("high")),
        ("claude-sonnet-4-5", None, None),
        ("claude-fake", Some(""), None),
    ];
    let mut problems = Vec::new();
    for (index, (model, effort, expected_effort)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join(format!("selection-{index}.log"));
        let mut turn_ctx = ctx(dir.path(), None);
        turn_ctx.model = model.to_owned();
        turn_ctx.reasoning_effort = effort.map(str::to_owned);
        let (tx, mut rx) = mpsc::channel(64);
        adapter(&log)
            .start_turn(turn_ctx, tx)
            .await
            .expect("start selection turn");
        let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
        let argv = argv_of(&log_lines(&log));
        if value_after(&argv, "--model").as_deref() != Some(model)
            || count_arg(&argv, "--model") != 1
        {
            problems.push(format!("case {index} model expected {model:?}: {argv:?}"));
        }
        if value_after(&argv, "--effort").as_deref() != expected_effort {
            problems.push(format!(
                "case {index} effort expected {expected_effort:?}: {argv:?}"
            ));
        }
        if count_arg(&argv, "--include-partial-messages") != 1 {
            problems.push(format!(
                "case {index} missing --include-partial-messages: {argv:?}"
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "selection flag mismatches:\n{}",
        problems.join("\n")
    );
}

#[tokio::test]
async fn context_env_reaches_child_without_mutating_host() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_dir = dir.path().join("session-a-config");
    let config_dir_value = config_dir.to_string_lossy().into_owned();
    let log = dir.path().join("env.log");
    let host_config_before = std::env::var("CLAUDE_CONFIG_DIR").ok();
    let host_custom_before = std::env::var("BRAID_TEST_SESSION_ENV").ok();
    let cli = adapter(&log).with_env(
        "FAKE_CLAUDE_ECHO_ENV",
        "CLAUDE_CONFIG_DIR,BRAID_TEST_SESSION_ENV",
    );
    let mut turn_ctx = ctx(dir.path(), None);
    turn_ctx.env = vec![
        ("CLAUDE_CONFIG_DIR".to_owned(), config_dir_value.clone()),
        ("BRAID_TEST_SESSION_ENV".to_owned(), "session-a".to_owned()),
    ];
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(turn_ctx, tx)
        .await
        .expect("start per-session env turn");
    let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let lines = log_lines(&log);
    let echoed = lines
        .iter()
        .find_map(|entry| entry.get("env_echo")?.as_object())
        .expect("fixture should echo requested env keys");
    assert_eq!(
        echoed.get("CLAUDE_CONFIG_DIR").and_then(Value::as_str),
        Some(config_dir_value.as_str()),
        "child config dir: {echoed:?}"
    );
    assert_eq!(
        echoed.get("BRAID_TEST_SESSION_ENV").and_then(Value::as_str),
        Some("session-a"),
        "child custom env: {echoed:?}"
    );
    assert_eq!(
        std::env::var("CLAUDE_CONFIG_DIR").ok(),
        host_config_before,
        "host CLAUDE_CONFIG_DIR was mutated"
    );
    assert_eq!(
        std::env::var("BRAID_TEST_SESSION_ENV").ok(),
        host_custom_before,
        "host custom env was mutated"
    );
}

#[tokio::test]
async fn proxy_env_reaches_provider_child_and_overrides_inherited_proxy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("proxy-env.log");
    let host_proxy_before = std::env::var("HTTPS_PROXY").ok();
    let cli = adapter(&log)
        .with_env("FAKE_CLAUDE_ECHO_ENV", "HTTPS_PROXY,NO_PROXY,https_proxy")
        .with_proxy_env(&braid_core::proxy::ProxyEnv::for_relay(
            "http://127.0.0.1:45123",
        ));
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start proxied turn");
    let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let lines = log_lines(&log);
    let echoed = lines
        .iter()
        .find_map(|entry| entry.get("env_echo")?.as_object())
        .expect("fixture should echo proxy env keys");
    assert_eq!(
        echoed.get("HTTPS_PROXY").and_then(Value::as_str),
        Some("http://127.0.0.1:45123")
    );
    assert_eq!(
        echoed.get("https_proxy").and_then(Value::as_str),
        Some("http://127.0.0.1:45123")
    );
    assert_eq!(
        echoed.get("NO_PROXY").and_then(Value::as_str),
        Some("localhost,127.0.0.1,::1")
    );
    assert_eq!(std::env::var("HTTPS_PROXY").ok(), host_proxy_before);
}

#[tokio::test]
async fn thinking_blocks_and_partial_deltas_stream_without_duplicate_final_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("deltas.log");
    let cli = adapter(&log).with_env("FAKE_CLAUDE_DELTAS", "1");
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start delta turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let reasoning_chunks = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::ReasoningDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let reasoning = reasoning_chunks.concat();
    let chunks = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let text = chunks.concat();
    let mut problems = Vec::new();
    if reasoning_chunks != vec!["partial ", "thought "] {
        problems.push(format!(
            "one ReasoningDelta per distinct thinking chunk expected: {reasoning_chunks:?}"
        ));
    }
    if reasoning != "partial thought " || reasoning.matches("partial thought ").count() != 1 {
        problems.push(format!(
            "final thinking block duplicated the streamed deltas: {reasoning:?}"
        ));
    }
    if chunks != vec!["dedup ", "answer"] {
        problems.push(format!("partial text_delta chunks expected: {chunks:?}"));
    }
    if text != "dedup answer" {
        problems.push(format!("text deltas joined to {text:?}"));
    }
    if text.matches("dedup answer").count() != 1 {
        problems.push(format!("final assistant text was duplicated: {text:?}"));
    }
    if !events
        .iter()
        .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
    {
        problems.push(format!("turn did not complete: {events:?}"));
    }
    assert!(
        problems.is_empty(),
        "thinking/delta mismatches:\n{}",
        problems.join("\n")
    );
}

#[tokio::test]
async fn stream_deltas_of_two_assistant_messages_keep_message_scoped_segment_ids() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("multi-message-deltas.log");
    let cli = adapter(&log).with_env("FAKE_CLAUDE_MULTI_MESSAGE_DELTAS", "1");
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start multi-message delta turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let deltas = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TextDelta { text, segment_id } => {
                Some((text.as_str(), segment_id.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let expected = vec![
        ("narration ", Some("msg-1:block:0".to_owned())),
        ("final report", Some("msg-2:block:0".to_owned())),
    ];
    let mut problems = Vec::new();
    if deltas != expected {
        problems.push(format!("message-scoped text deltas expected: {deltas:?}"));
    }
    let text = deltas.iter().map(|(text, _)| *text).collect::<String>();
    if text != "narration final report" {
        problems.push(format!("text deltas joined to {text:?}"));
    }
    if !events
        .iter()
        .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
    {
        problems.push(format!("turn did not complete: {events:?}"));
    }
    assert!(
        problems.is_empty(),
        "multi-message delta mismatches:\n{}",
        problems.join("\n")
    );
}

#[tokio::test]
async fn assistant_message_with_two_text_parts_keeps_both_without_duplicating_the_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("two-text-parts.log");
    let cli = adapter(&log)
        .with_env("FAKE_CLAUDE_DELTAS", "1")
        .with_env("FAKE_CLAUDE_SECOND_TEXT_PART", " extra answer");
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start two-text-part turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let chunks = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    let text = chunks.concat();
    let mut problems = Vec::new();
    if chunks != vec!["dedup ", "answer", " extra answer"] {
        problems.push(format!("two final text parts expected: {chunks:?}"));
    }
    if text != "dedup answer extra answer" {
        problems.push(format!("text deltas joined to {text:?}"));
    }
    if text.matches("dedup answer").count() != 1 {
        problems.push(format!(
            "the first final text part was duplicated: {text:?}"
        ));
    }
    if !events
        .iter()
        .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
    {
        problems.push(format!("turn did not complete: {events:?}"));
    }
    assert!(
        problems.is_empty(),
        "two-text-part mismatches:\n{}",
        problems.join("\n")
    );
}

#[tokio::test]
async fn list_models_returns_complete_descriptors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let models = adapter(&dir.path().join("models.log"))
        .list_models()
        .await
        .expect("list models");
    assert!(!models.is_empty(), "model list must not be empty");
    for model in &models {
        assert!(
            !model.model_id.trim().is_empty(),
            "empty model_id: {model:?}"
        );
        assert!(
            !model.display_name.trim().is_empty(),
            "empty display_name: {model:?}"
        );
        assert!(
            !model.reasoning_efforts.is_empty(),
            "empty reasoning_efforts: {model:?}"
        );
        assert!(
            model
                .reasoning_efforts
                .iter()
                .all(|effort| !effort.trim().is_empty()),
            "empty effort entry: {model:?}"
        );
    }

    let sonnets: Vec<_> = models
        .iter()
        .filter(|model| model.model_id == "claude-sonnet-5-5")
        .collect();
    assert_eq!(
        sonnets.len(),
        1,
        "aliases must collapse to one claude-sonnet-5-5 descriptor: {models:?}"
    );
    let sonnet = sonnets[0];
    assert_eq!(
        sonnet.display_name, "Sonnet 5.5",
        "the family-matching alias must win with its resolved version: {sonnet:?}"
    );
    assert_eq!(
        sonnet.default_reasoning_effort.as_deref(),
        Some("high"),
        "effective default effort must come from the CLI: {sonnet:?}"
    );
    assert_eq!(
        sonnet
            .reasoning_efforts
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["low", "medium", "high"],
        "sonnet efforts must come from the CLI: {sonnet:?}"
    );

    let haiku = models
        .iter()
        .find(|model| model.model_id == "claude-haiku-5-5")
        .unwrap_or_else(|| panic!("catalog must contain claude-haiku-5-5: {models:?}"));
    assert_eq!(
        haiku.display_name, "Haiku 5.5",
        "haiku descriptor must carry its resolved version in the label: {haiku:?}"
    );
    assert_eq!(
        haiku.default_reasoning_effort.as_deref(),
        Some("medium"),
        "claude-haiku-5-5 default effort must be medium: {haiku:?}"
    );
    assert_eq!(
        haiku
            .reasoning_efforts
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["low", "medium"],
        "haiku efforts must come from the CLI: {haiku:?}"
    );
    assert!(
        !models
            .iter()
            .any(|model| model.model_id == "claude-sonnet-4-5"),
        "stale claude-sonnet-4-5 must not be reported: {models:?}"
    );
    assert!(
        !models
            .iter()
            .any(|model| model.model_id == "claude-opus-4-1"),
        "stale claude-opus-4-1 must not be reported: {models:?}"
    );

    let fallback_adapter =
        adapter(&dir.path().join("fallback-models.log")).with_env("FAKE_CLAUDE_EMPTY_MODELS", "1");
    let fallback = fallback_adapter
        .list_models()
        .await
        .expect("fallback list models");
    assert!(
        !fallback.is_empty(),
        "fallback list must not be empty when the CLI reports no models"
    );
    assert!(
        fallback.iter().any(|model| model.model_id == "default"),
        "fallback list must contain default: {fallback:?}"
    );
}

// AC-003: labels carry the version from the resolved model id while the dispatch id stays resolved.
#[tokio::test]
async fn claude_configured_default_model_is_ordered_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let models = adapter(&dir.path().join("default-model.log"))
        .with_env("FAKE_CLAUDE_DEFAULT_MODEL", "haiku")
        .list_models()
        .await
        .expect("list models");
    assert_eq!(
        models.first().map(|model| model.model_id.as_str()),
        Some("claude-haiku-5-5"),
        "the CLI's configured default model must be listed first: {models:?}"
    );
}

#[tokio::test]
async fn claude_labels_include_resolved_version_ac003() {
    let dir = tempfile::tempdir().expect("tempdir");
    let models = adapter(&dir.path().join("versioned-labels.log"))
        .list_models()
        .await
        .expect("list models");

    for (model_id, expected_label) in [
        ("claude-sonnet-5-5", "Sonnet 5.5"),
        ("claude-haiku-5-5", "Haiku 5.5"),
        ("claude-fable-5-2", "Fable 5.2"),
    ] {
        let rows: Vec<_> = models
            .iter()
            .filter(|model| model.model_id == model_id)
            .collect();
        assert_eq!(
            rows.len(),
            1,
            "aliases must collapse to one row for {model_id}: {models:?}"
        );
        assert_eq!(
            rows[0].display_name, expected_label,
            "{model_id} must carry its resolved version in the label: {models:?}"
        );
    }
    for alias in ["sonnet", "haiku", "fable"] {
        assert!(
            !models.iter().any(|model| model.model_id == alias),
            "{alias} must not become a dispatch id: {models:?}"
        );
    }
}

// AC-008: a resolved id with no parseable version falls back to the CLI display name.
#[tokio::test]
async fn claude_unparseable_version_falls_back_to_display_name_ac008() {
    let dir = tempfile::tempdir().expect("tempdir");
    let models = adapter(&dir.path().join("unparseable-version.log"))
        .list_models()
        .await
        .expect("list models");

    let row = models
        .iter()
        .find(|model| model.model_id == "claude-sonnet-latest")
        .unwrap_or_else(|| panic!("catalog must contain claude-sonnet-latest: {models:?}"));
    assert_eq!(
        row.display_name, "Sonnet Preview",
        "unparseable version must fall back to the CLI display name: {row:?}"
    );
}

// AC-008: a display name that already carries the version must not gain a duplicate suffix.
#[tokio::test]
async fn claude_custom_display_name_keeps_version_once_ac008() {
    let dir = tempfile::tempdir().expect("tempdir");
    let models = adapter(&dir.path().join("custom-display-name.log"))
        .list_models()
        .await
        .expect("list models");

    let row = models
        .iter()
        .find(|model| model.model_id == "claude-opus-5-7")
        .unwrap_or_else(|| panic!("catalog must contain claude-opus-5-7: {models:?}"));
    assert_eq!(
        row.display_name, "Opus 5.7 (Custom)",
        "custom display name must stay verbatim: {row:?}"
    );
    assert_eq!(
        row.display_name.matches("5.7").count(),
        1,
        "version must appear exactly once: {row:?}"
    );
}

#[tokio::test]
async fn compact_boundary_frame_normalizes_to_shared_compaction_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("compaction.log");
    let script = compaction_fixture(dir.path());
    let cli = ClaudeCliAdapter::with_command("node", vec![script.to_string_lossy().into_owned()])
        .with_env("FAKE_CLAUDE_LOG", log.to_string_lossy());

    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start claude turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let compaction = events
        .iter()
        .find(|event| {
            serde_json::to_value(event)
                .ok()
                .is_some_and(|value| value["type"] == json!("context_compacted"))
        })
        .unwrap_or_else(|| panic!("compact_boundary must normalize: {events:?}"));
    let value = serde_json::to_value(compaction).expect("compaction event json");
    assert_eq!(value["before_tokens"], json!(120000));
    assert_eq!(value["after_tokens"], json!(24000));
    assert_eq!(value["failed"], json!(false));
    assert!(value["reason"].is_null(), "{value}");
}

#[tokio::test]
async fn fork_and_rewind_report_unsupported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cli = adapter(&dir.path().join("unsupported.log"));
    assert!(
        matches!(
            cli.fork_session("session-fake-claude", dir.path()).await,
            Err(AdapterError::Unsupported(_))
        ),
        "fork_session must report Unsupported"
    );
    assert!(
        matches!(
            cli.rewind("session-fake-claude", 2).await,
            Err(AdapterError::Unsupported(_))
        ),
        "rewind must report Unsupported"
    );
}

// AC-006: an unsupported rewind rejects locally without spawning the CLI subprocess.
#[tokio::test]
async fn rewind_reports_unsupported_without_spawning_the_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("rewind-no-spawn.log");
    let cli = adapter(&log);

    let result = cli.rewind("session-fake-claude", 3).await;
    assert!(
        matches!(result, Err(AdapterError::Unsupported(_))),
        "rewind must be Unsupported: {result:?}"
    );
    assert!(
        !log.exists(),
        "an unsupported rewind must not spawn the CLI (no fixture log expected)"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn close_session_terminates_the_tracked_session_child() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("close.log");
    let child_pid_file = dir.path().join("close-child.pid");
    let cli = adapter(&log).with_env("FAKE_CLAUDE_CHILD", "1").with_env(
        "FAKE_CLAUDE_CHILD_PID_FILE",
        child_pid_file.to_string_lossy(),
    );
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start close-session turn");
    let session_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::TurnStarted {
                    provider_session_id: Some(id),
                }) => break id,
                Some(_) => {}
                None => panic!("stream closed before TurnStarted"),
            }
        }
    })
    .await
    .expect("TurnStarted with a session id");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if child_pid_file.exists()
                && log_lines(&log)
                    .iter()
                    .any(|entry| entry.get("pid").is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("fixture should log its pid and spawn a child");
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

    cli.close_session(&session_id).await.expect("close session");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !process_alive(&adapter_pid) && !process_alive(&child_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("close_session should terminate adapter and child within 5s");
}

// AC-003: Claude tool frames normalize into the shared vocabulary with category evidence.
#[tokio::test]
async fn tool_frames_emit_shared_vocabulary_and_typed_evidence() {
    let dir = tempfile::tempdir().expect("temp dir");
    let script = dir.path().join("fake-claude-tools.mjs");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function emit(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  // Claude stream-json: accept tool use/result and emit assistant blocks then result
  emit({ type: "system", session_id: "sess-1" });
  const tools = [
    { id:"t1", name:"Bash", input:{ command:"cargo test", run_in_background: true, timeout: 120000 } },
    { id:"t2", name:"Write", input:{ file_path:"src/a.ts", content:"x" } },
    { id:"t3", name:"Read", input:{ file_path:"src/a.ts" } },
    { id:"t4", name:"Grep", input:{ pattern:"needle" } },
    { id:"t5", name:"WebSearch", input:{ query:"braid" } },
    { id:"t6", name:"WebFetch", input:{ url:"https://example.test/doc" } },
    { id:"t7", name:"Skill", input:{ skill:"planning", args:"build" } },
    { id:"t8", name:"mystery_future_tool", input:{ } },
  ];
  for (const t of tools) {
    emit({ type:"assistant", message:{ role:"assistant", content:[{ type:"tool_use", id:t.id, name:t.name, input:t.input }] } });
    emit({ type:"user", message:{ role:"user", content:[{ type:"tool_result", tool_use_id:t.id, content:"ok" }] } });
  }
  emit({ type:"assistant", message:{ role:"assistant", content:[{ type:"text", text:"done" }] } });
  emit({ type:"result", subtype:"success", is_error:false, result:"done", duration_ms:1, duration_api_ms:1, num_turns:1, session_id:"sess-1", total_cost_usd:0, uuid:"u1" });
  process.exit(0);
});
"#,
    ).expect("write script");
    let ad = ClaudeCliAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<NormalizedAgentEvent>(128);
    let _handle = ad
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start");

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
        "expected 8 tool starts, got {started:?}"
    );
    let names: Vec<String> = started.iter().map(|(_, n, _)| n.clone()).collect();
    for expected in [
        "Bash",
        "Write",
        "Read",
        "Grep",
        "WebSearch",
        "WebFetch",
        "Skill",
        "mystery_future_tool",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "missing tool {expected} in {names:?}"
        );
    }
    // The host classifies a command tool from its own input, so the provider's arguments must reach
    // it byte-for-byte: a dropped `run_in_background` would hide a background job from the runtime.
    let bash = started
        .iter()
        .find(|(_, name, _)| name == "Bash")
        .expect("a Bash tool start");
    assert_eq!(
        bash.2,
        json!({ "command": "cargo test", "run_in_background": true, "timeout": 120000 }),
        "the provider's tool input must pass through unmodified"
    );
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
    assert!(completed.len() >= 8, "expected 8 tool completions");
}

// REQ-016 / AC-022: the CLI reports a subagent's own stream-json messages with
// `parent_tool_use_id` set to the launching Task tool id. Those messages belong to the child run
// and must not be published as parent text, reasoning or tools.
const CHILD_STREAM_SCRIPT: &str = r#"
import { createInterface } from "node:readline";

const SESSION = "session-child-fake";
function emit(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

emit({ type: "system", subtype: "init", session_id: SESSION, model: "claude-fake" });

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  if (frame?.type !== "user") return;
  emit({
    type: "assistant",
    message: {
      role: "assistant",
      content: [{
        type: "tool_use",
        id: "toolu-task-1",
        name: "Task",
        input: { description: "Explore the adapter tests", prompt: "Inspect the adapter tests" },
      }],
    },
    parent_tool_use_id: null,
    session_id: SESSION,
  });
  emit({
    type: "stream_event",
    event: { type: "content_block_delta", delta: { type: "thinking_delta", thinking: "child reasoning" } },
    parent_tool_use_id: "toolu-task-1",
    session_id: SESSION,
  });
  emit({
    type: "assistant",
    message: { role: "assistant", content: [{ type: "text", text: "child answer" }] },
    parent_tool_use_id: "toolu-task-1",
    session_id: SESSION,
  });
  emit({
    type: "assistant",
    message: {
      role: "assistant",
      content: [{ type: "tool_use", id: "toolu-child-1", name: "Bash", input: { command: "ls" } }],
    },
    parent_tool_use_id: "toolu-task-1",
    session_id: SESSION,
  });
  emit({
    type: "user",
    message: {
      role: "user",
      content: [{
        type: "tool_result",
        tool_use_id: "toolu-child-1",
        content: [{ type: "text", text: "listed" }],
      }],
    },
    parent_tool_use_id: "toolu-task-1",
    session_id: SESSION,
  });
  emit({
    type: "user",
    message: {
      role: "user",
      content: [{
        type: "tool_result",
        tool_use_id: "toolu-task-1",
        content: [{ type: "text", text: "child finished the task" }],
      }],
    },
    parent_tool_use_id: null,
    session_id: SESSION,
  });
  emit({
    type: "result",
    subtype: "success",
    result: "done",
    session_id: SESSION,
    usage: { input_tokens: 1, output_tokens: 2 },
  });
  lines.close();
});
"#;

fn child_stream_adapter(dir: &Path) -> ClaudeCliAdapter {
    let script = dir.join("child-stream-claude.mjs");
    std::fs::write(&script, CHILD_STREAM_SCRIPT).expect("child stream script should be written");
    ClaudeCliAdapter::with_command("node", vec![script.to_string_lossy().into_owned()])
}

async fn collect_until_terminal(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
) -> Vec<NormalizedAgentEvent> {
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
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
    })
    .await
    .expect("the turn reaches its terminal event");
    events
}

#[tokio::test]
async fn ac022_parent_tool_use_id_messages_stream_child_items_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let adapter = child_stream_adapter(dir.path());
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start child stream turn");
    let events = collect_until_terminal(&mut rx).await;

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
        "the launching Task tool_use starts exactly one child run: {events:?}"
    );
    let (subagent_id, parent_tool_call_id, title, prompt, capabilities) = started[0].clone();
    assert_eq!(
        parent_tool_call_id.as_deref(),
        Some("toolu-task-1"),
        "the child run id is tied to the launching Task tool call"
    );
    assert!(
        title.contains("Explore the adapter tests"),
        "the child run keeps the Task description: {title}"
    );
    assert!(
        prompt.contains("Inspect the adapter tests"),
        "the child run keeps the Task prompt: {prompt}"
    );
    assert!(
        capabilities.native_child_events,
        "parent_tool_use_id messages are native child events"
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
        "child text and reasoning arrive first in provider order: {events:?}"
    );
    assert_eq!(items.len(), 3, "one child tool item is emitted: {items:?}");
    assert_eq!(items[2].0, SubagentItemKind::Tool);
    assert!(
        items[2].1.contains("Bash"),
        "the child tool item keeps its tool evidence: {items:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } | NormalizedAgentEvent::ReasoningDelta { text, .. }
                if text == "child answer" || text == "child reasoning"
        )),
        "child text must not be published as parent deltas: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolStarted { tool_call_id, .. } if tool_call_id == "toolu-child-1"
        )),
        "a child tool must not appear as a parent tool call: {events:?}"
    );

    let completed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id: id,
                status,
                result_preview,
                ..
            } if *id == subagent_id => Some((*status, result_preview.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        completed.len(),
        1,
        "the Task tool result ends the child run exactly once: {events:?}"
    );
    assert_eq!(completed[0].0, SubagentStatus::Completed);
    assert!(
        completed[0]
            .1
            .as_deref()
            .is_some_and(|preview| preview.contains("child finished")),
        "the completed run carries the Task result preview: {completed:?}"
    );
}

const CHILD_DELTA_SCRIPT: &str = r#"
import { createInterface } from "node:readline";

const SESSION = "session-child-delta";
function emit(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

emit({ type: "system", subtype: "init", session_id: SESSION, model: "claude-fake" });

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  if (frame?.type !== "user") return;
  emit({
    type: "assistant",
    message: {
      role: "assistant",
      content: [{
        type: "tool_use",
        id: "toolu-task-delta",
        name: "Task",
        input: { description: "Inspect once", prompt: "Inspect the child stream" },
      }],
    },
    parent_tool_use_id: null,
    session_id: SESSION,
  });
  emit({
    type: "stream_event",
    event: { type: "content_block_delta", delta: { type: "text_delta", text: "child answer" } },
    parent_tool_use_id: "toolu-task-delta",
    session_id: SESSION,
  });
  emit({
    type: "assistant",
    message: { role: "assistant", content: [{ type: "text", text: "child answer" }] },
    parent_tool_use_id: "toolu-task-delta",
    session_id: SESSION,
  });
  emit({
    type: "stream_event",
    event: { type: "content_block_delta", delta: { type: "thinking_delta", thinking: "child reasoning" } },
    parent_tool_use_id: "toolu-task-delta",
    session_id: SESSION,
  });
  emit({
    type: "assistant",
    message: { role: "assistant", content: [{ type: "thinking", thinking: "child reasoning" }] },
    parent_tool_use_id: "toolu-task-delta",
    session_id: SESSION,
  });
  emit({
    type: "user",
    message: {
      role: "user",
      content: [{
        type: "tool_result",
        tool_use_id: "toolu-task-delta",
        content: [{ type: "text", text: "child finished the task" }],
      }],
    },
    parent_tool_use_id: null,
    session_id: SESSION,
  });
  emit({
    type: "result",
    subtype: "success",
    result: "done",
    session_id: SESSION,
    usage: { input_tokens: 1, output_tokens: 2 },
  });
  lines.close();
});
"#;

#[tokio::test]
async fn ac022_child_delta_and_final_assistant_message_emit_one_item_per_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("child-delta-claude.mjs");
    std::fs::write(&script, CHILD_DELTA_SCRIPT).expect("child delta script should be written");
    let adapter =
        ClaudeCliAdapter::with_command("node", vec![script.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(64);
    adapter
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start child delta turn");
    let events = collect_until_terminal(&mut rx).await;

    let subagent_id = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::SubagentStarted { subagent_id, .. } => Some(subagent_id.clone()),
            _ => None,
        })
        .expect("the Task launch registers one child run");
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

    let messages: Vec<String> = items
        .iter()
        .filter(|(kind, _)| *kind == SubagentItemKind::Message)
        .map(|(_, text)| text.clone())
        .collect();
    let reasoning: Vec<String> = items
        .iter()
        .filter(|(kind, _)| *kind == SubagentItemKind::Reasoning)
        .map(|(_, text)| text.clone())
        .collect();
    assert_eq!(
        messages,
        vec!["child answer".to_owned()],
        "a text block streamed as a delta and repeated in the assistant message is one item: {items:?}"
    );
    assert_eq!(
        reasoning,
        vec!["child reasoning".to_owned()],
        "a thinking block streamed as a delta and repeated in the assistant message is one item: {items:?}"
    );
    assert_eq!(
        items.len(),
        2,
        "the child stream must not duplicate a block already delivered as a delta: {items:?}"
    );
}

#[test]
fn ac023_claude_capabilities_advertise_child_events_without_fabricated_controls() {
    let capabilities = ClaudeCliAdapter::with_command("node", Vec::new()).capabilities();
    assert!(
        capabilities.supports_subagent_events,
        "parent_tool_use_id messages are native child events"
    );
    assert!(
        !capabilities.supports_subagent_steer,
        "stream-json exposes no per-child steering channel"
    );
    assert!(
        !capabilities.supports_subagent_cancel,
        "stream-json exposes no per-child cancellation channel"
    );
    assert!(
        !capabilities.supports_child_approval,
        "a control request carries no parent tool link, so it cannot be attributed to a child"
    );
    assert!(
        !capabilities.supports_session_fork,
        "the adapter implements no session fork"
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
async fn all_permission_modes_map_to_expected_claude_flags() {
    let cases = [
        (
            PermissionMode::Supervised,
            Some("manual"),
            true,
            false,
            "supervised",
        ),
        (
            PermissionMode::AutoAcceptEdits,
            Some("acceptEdits"),
            true,
            false,
            "auto-accept edits",
        ),
        (PermissionMode::Auto, Some("auto"), false, false, "auto"),
        (PermissionMode::FullAccess, None, false, true, "full access"),
        (
            PermissionMode::Unknown,
            Some("manual"),
            true,
            false,
            "unknown fallback",
        ),
    ];
    for (index, (permission, mode_value, host_prompts, dangerous, label)) in
        cases.into_iter().enumerate()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join(format!("mode-{index}.log"));
        let mut turn_ctx = ctx(dir.path(), None);
        turn_ctx.permission_mode = permission;
        turn_ctx.interaction_mode = InteractionMode::Normal;
        let (tx, mut rx) = mpsc::channel(64);
        adapter(&log)
            .start_turn(turn_ctx, tx)
            .await
            .expect("start mode-mapping turn");
        let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
        let argv = argv_of(&log_lines(&log));
        match mode_value {
            Some(expected) => assert_eq!(
                value_after(&argv, "--permission-mode").as_deref(),
                Some(expected),
                "{label} mode flag: {argv:?}"
            ),
            None => assert!(
                !has_arg(&argv, "--permission-mode"),
                "{label} must not send --permission-mode: {argv:?}"
            ),
        }
        assert_eq!(
            value_after(&argv, "--permission-prompts").as_deref(),
            host_prompts.then_some("host"),
            "{label} host prompts: {argv:?}"
        );
        assert_eq!(
            has_arg(&argv, "--dangerously-skip-permissions"),
            dangerous,
            "{label} dangerous skip: {argv:?}"
        );
        if host_prompts {
            assert!(
                has_arg(&argv, "--permission-prompt-tool") && has_arg(&argv, "stdio"),
                "{label} must keep stdio permission prompt tool: {argv:?}"
            );
        }
        if dangerous {
            assert!(
                !has_arg(&argv, "--permission-prompts") && !has_arg(&argv, "manual"),
                "{label} must not request host prompts: {argv:?}"
            );
        }
    }
}

#[tokio::test]
async fn session_instructions_append_system_prompt_without_touching_user_frame() {
    for (session, instructions, expected) in [
        (
            None,
            Some("Use the native steps tool."),
            Some("Use the native steps tool."),
        ),
        (
            Some("session-existing"),
            Some("Use the native steps tool."),
            Some("Use the native steps tool."),
        ),
        (None, None, None),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("instructions.log");
        let mut turn_ctx = ctx(dir.path(), session);
        turn_ctx.session_instructions = instructions.map(str::to_owned);

        let (tx, mut rx) = mpsc::channel(64);
        adapter(&log)
            .start_turn(turn_ctx, tx)
            .await
            .expect("start instructions turn");
        let _ = collect_to_completion(&mut rx, Duration::from_secs(5)).await;

        let lines = log_lines(&log);
        let argv = argv_of(&lines);
        assert_eq!(
            value_after(&argv, "--append-system-prompt").as_deref(),
            expected,
            "instruction flag mismatch: {argv:?}"
        );
        assert_eq!(
            count_arg(&argv, "--append-system-prompt"),
            usize::from(expected.is_some()),
            "instruction flag count: {argv:?}"
        );
        let content = first_input_content(&lines);
        assert_eq!(content.len(), 1, "the user frame stays one text block");
        assert_eq!(content[0]["type"], json!("text"));
        assert_eq!(content[0]["text"], json!("hello"));
    }
}

// Scripted fake CLI for shell-task lifecycle and `stop_task` control requests.
//
// The task frames mirror the CLI stream: `system/task_started` correlates the launching
// `tool_use_id` with the CLI `task_id`, `task_updated` patches its status, and `task_notification`
// reports the terminal status. `FAKE_CLAUDE_TASK_MODE` selects a backgrounded or foreground
// `local_bash` task (`updated_terminal` reports the terminal `task_updated` patch without a
// notification); `FAKE_CLAUDE_STOP` selects the stop_task answer (`success`, `error` or `none` for
// silence). Every incoming control request is logged for audit.
const TASK_FIXTURE: &str = r#"import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const SESSION = "session-cli-tasks";
const logPath = process.env.FAKE_CLAUDE_LOG;
const mode = process.env.FAKE_CLAUDE_TASK_MODE ?? "background";
const stop = process.env.FAKE_CLAUDE_STOP ?? "success";
const TASK = mode === "foreground"
  ? { tool: "tool-fg", cli: "cli-task-fg", backgrounded: false, command: "pnpm dev" }
  : { tool: "tool-bg", cli: "cli-task-bg", backgrounded: true, command: "npm run dev" };
const SIBLING = { tool: "tool-bg2", cli: "cli-task-bg2", command: "npm run worker" };

function log(entry) {
  if (!logPath) return;
  appendFileSync(logPath, `${JSON.stringify(entry)}\n`);
}

function emit(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

function successResult() {
  return {
    type: "result",
    subtype: "success",
    result: "done",
    session_id: SESSION,
    usage: { input_tokens: 1, output_tokens: 2 },
  };
}

process.on("SIGTERM", () => process.exit(0));
process.on("SIGINT", () => process.exit(0));
process.on("exit", () => log({ event: "process_exit" }));

let firstUserSeen = false;

function runFirstTurn() {
  emit({ type: "system", subtype: "init", session_id: SESSION });
  emit({
    type: "assistant",
    message: {
      role: "assistant",
      content: [
        {
          type: "tool_use",
          id: TASK.tool,
          name: "Bash",
          input: { command: TASK.command, run_in_background: TASK.backgrounded },
        },
      ],
    },
  });
  emit({
    type: "user",
    message: {
      role: "user",
      content: [
        {
          type: "tool_result",
          tool_use_id: TASK.tool,
          content: TASK.backgrounded
            ? `Command running in background with ID: ${TASK.cli}`
            : "ok",
        },
      ],
    },
  });
  emit({
    type: "system",
    subtype: "task_started",
    task_id: TASK.cli,
    tool_use_id: TASK.tool,
    task_type: "local_bash",
    is_backgrounded: TASK.backgrounded,
  });
  if (TASK.backgrounded) {
    emit({
      type: "system",
      subtype: "task_updated",
      task_id: TASK.cli,
      tool_use_id: TASK.tool,
      task_type: "local_bash",
      patch: { status: "running", is_backgrounded: true },
    });
  }
  if (mode === "background_sibling") {
    emit({
      type: "system",
      subtype: "task_started",
      task_id: SIBLING.cli,
      tool_use_id: SIBLING.tool,
      task_type: "local_bash",
      is_backgrounded: true,
    });
    emit({
      type: "system",
      subtype: "task_updated",
      task_id: SIBLING.cli,
      tool_use_id: SIBLING.tool,
      task_type: "local_bash",
      patch: { status: "running", is_backgrounded: true },
    });
  }
  // A local_agent task is not a shell task and must never surface as a background job update.
  emit({
    type: "system",
    subtype: "task_started",
    task_id: "cli-agent",
    tool_use_id: "tool-agent",
    task_type: "local_agent",
    is_backgrounded: true,
  });
  emit({
    type: "system",
    subtype: "task_notification",
    task_id: "cli-agent",
    task_type: "local_agent",
    status: "completed",
  });
  emit({
    type: "assistant",
    message: { role: "assistant", content: [{ type: "text", text: "task registered" }] },
  });
  if (mode === "updated_terminal") {
    // The terminal patch closes the task without a following task_notification.
    emit({
      type: "system",
      subtype: "task_updated",
      task_id: TASK.cli,
      tool_use_id: TASK.tool,
      task_type: "local_bash",
      patch: { status: "completed", is_backgrounded: false },
    });
    emit(successResult());
  }
  if (mode === "background_completed") {
    // The turn completes while its backgrounded shell task is still live.
    emit(successResult());
  }
}

const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  if (frame?.type === "control_request") {
    log({ control_request: frame.request, request_id: frame.request_id });
    if (frame?.request?.subtype === "stop_task" && stop !== "none") {
      const stopSucceeds =
        stop === "success" ||
        (stop === "sibling_success" && frame.request.task_id === SIBLING.cli);
      if (stopSucceeds) {
        emit({
          type: "control_response",
          response: { subtype: "success", request_id: frame.request_id, response: { status: "stopped" } },
        });
        emit({
          type: "system",
          subtype: "task_notification",
          task_id: frame.request.task_id,
          status: "stopped",
        });
        if (mode !== "background_completed") emit(successResult());
      } else {
        emit({
          type: "control_response",
          response: { subtype: "error", request_id: frame.request_id, error: "Task not found" },
        });
      }
    }
    return;
  }
  if (frame?.type === "control_response") {
    log(frame);
    return;
  }
  if (frame?.type !== "user") return;
  if (!firstUserSeen) {
    firstUserSeen = true;
    runFirstTurn();
  }
});
"#;

/// Writes the scripted shell-task fake CLI into the test's temporary directory.
fn task_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("fake_claude_tasks.mjs");
    std::fs::write(&path, TASK_FIXTURE).expect("write task fixture");
    path
}

/// Adapter bound to the scripted shell-task fake CLI with the selected mode and stop behaviour.
fn task_adapter(dir: &Path, log: &Path, mode: &str, stop: &str) -> ClaudeCliAdapter {
    ClaudeCliAdapter::with_command(
        "node",
        vec![task_fixture(dir).to_string_lossy().into_owned()],
    )
    .with_env("FAKE_CLAUDE_LOG", log.to_string_lossy())
    .with_env("FAKE_CLAUDE_TASK_MODE", mode)
    .with_env("FAKE_CLAUDE_STOP", stop)
}

/// Drains events until one satisfies `predicate`, including it in the returned list.
async fn drain_until(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
    timeout: Duration,
    mut predicate: impl FnMut(&NormalizedAgentEvent) -> bool,
) -> Vec<NormalizedAgentEvent> {
    let mut events = Vec::new();
    tokio::time::timeout(timeout, async {
        loop {
            let Some(event) = rx.recv().await else {
                panic!("event stream closed early: {events:?}");
            };
            let matched = predicate(&event);
            events.push(event);
            if matched {
                break;
            }
        }
    })
    .await
    .expect("expected event should arrive before timeout");
    events
}

/// Waits until the fake CLI has registered its shell task and announced it with a text block.
async fn drain_until_task_registered(
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
) -> Vec<NormalizedAgentEvent> {
    drain_until(rx, Duration::from_secs(5), |event| {
        matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "task registered"
        )
    })
    .await
}

fn stop_requests(log: &Path) -> Vec<Value> {
    let Ok(content) = std::fs::read_to_string(log) else {
        return Vec::new();
    };
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("bad log line"))
        .filter_map(|entry: Value| entry.get("control_request").cloned())
        .collect()
}

/// Whether the fake CLI logged its own process exit.
fn process_exited(log: &Path) -> bool {
    let Ok(content) = std::fs::read_to_string(log) else {
        return false;
    };
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|entry| entry.get("event").and_then(Value::as_str) == Some("process_exit"))
}

fn job_updates(events: &[NormalizedAgentEvent]) -> Vec<(String, BackgroundTaskStatus)> {
    events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::BackgroundJobUpdated { job_id, status, .. } => {
                Some((job_id.clone(), *status))
            }
            _ => None,
        })
        .collect()
}

// A backgrounded `local_bash` task emits running provider job updates while the shell lives; the
// Bash tool result does not end it and only the CLI terminal frame closes it.
#[tokio::test]
async fn background_shell_task_keeps_running_until_cli_task_notification() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("tasks.log");
    let cli = task_adapter(dir.path(), &log, "background", "success");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start background task turn");

    let registered = drain_until_task_registered(&mut rx).await;
    assert!(
        registered.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolCompleted { tool_call_id, .. } if tool_call_id == "tool-bg"
        )),
        "the Bash launch result must already be delivered: {registered:?}"
    );
    assert_eq!(
        job_updates(&registered),
        vec![
            ("tool-bg".to_owned(), BackgroundTaskStatus::Running),
            ("tool-bg".to_owned(), BackgroundTaskStatus::Running),
        ],
        "task_started and task_updated both report the backgrounded task as running: {registered:?}"
    );

    cli.cancel_background_task(&handle, "tool-bg")
        .await
        .expect("stop_task should succeed");
    let completed = drain_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
    })
    .await;

    assert!(
        job_updates(&completed).contains(&("tool-bg".to_owned(), BackgroundTaskStatus::Cancelled)),
        "task_notification(stopped) must close the task as cancelled: {completed:?}"
    );
    let all: Vec<NormalizedAgentEvent> = registered.into_iter().chain(completed).collect();
    assert!(
        job_updates(&all)
            .iter()
            .all(|(job_id, status)| job_id == "tool-bg" && *status != BackgroundTaskStatus::Failed),
        "no other task may be published and no failure may be invented: {all:?}"
    );
    assert!(
        !job_updates(&all)
            .iter()
            .any(|(job_id, _)| job_id == "tool-agent"),
        "local_agent tasks are not shell tasks: {all:?}"
    );

    let requests = stop_requests(&log);
    assert_eq!(
        requests.len(),
        1,
        "one stop_task request expected: {requests:?}"
    );
    assert_eq!(requests[0]["subtype"], json!("stop_task"));
    assert_eq!(
        requests[0]["task_id"],
        json!("cli-task-bg"),
        "the request must carry the CLI task id, not the Braid tool call id"
    );
    assert!(
        !requests
            .iter()
            .any(|request| request["subtype"] == json!("initialize")),
        "no initialize handshake is sent: {requests:?}"
    );
}

// A foreground `local_bash` task emits no provider job updates, yet its task id still resolves to
// the CLI task id for stop_task.
#[tokio::test]
async fn foreground_shell_task_stop_sends_cli_task_id_without_job_updates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("foreground.log");
    let cli = task_adapter(dir.path(), &log, "foreground", "success");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start foreground task turn");

    let registered = drain_until_task_registered(&mut rx).await;
    assert!(
        job_updates(&registered).is_empty(),
        "foreground tasks do not emit provider job updates: {registered:?}"
    );

    cli.cancel_background_task(&handle, "tool-fg")
        .await
        .expect("stop_task should succeed");
    let completed = drain_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
    })
    .await;
    assert!(
        job_updates(&completed).is_empty(),
        "a foreground task never gains a job update: {completed:?}"
    );

    let requests = stop_requests(&log);
    assert_eq!(
        requests.len(),
        1,
        "one stop_task request expected: {requests:?}"
    );
    assert_eq!(requests[0]["subtype"], json!("stop_task"));
    assert_eq!(requests[0]["task_id"], json!("cli-task-fg"));
}

// A CLI error control_response falls back to terminating the CLI and still cancels the task.
#[tokio::test]
async fn stop_task_error_control_response_kills_cli_and_cancels() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("stop-error.log");
    let cli = task_adapter(dir.path(), &log, "foreground", "error");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start error task turn");
    let _ = drain_until_task_registered(&mut rx).await;

    cli.cancel_background_task(&handle, "tool-fg")
        .await
        .expect("a failed stop_task must kill the CLI and cancel the task");
    assert_eq!(stop_requests(&log).len(), 1, "the request was written once");
    assert!(
        process_exited(&log),
        "the CLI process must be terminated after the rejected stop_task"
    );
}

// A CLI owning another backgrounded shell task must not be killed when one stop_task errors.
#[tokio::test]
async fn stop_task_error_with_sibling_background_task_preserves_error_and_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("stop-sibling.log");
    let cli = task_adapter(dir.path(), &log, "background_sibling", "sibling_success");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start sibling task turn");
    let registered = drain_until_task_registered(&mut rx).await;
    assert!(
        job_updates(&registered).contains(&("tool-bg".to_owned(), BackgroundTaskStatus::Running))
            && job_updates(&registered)
                .contains(&("tool-bg2".to_owned(), BackgroundTaskStatus::Running)),
        "both backgrounded tasks must be registered: {registered:?}"
    );

    let error = cli
        .cancel_background_task(&handle, "tool-bg")
        .await
        .expect_err("a sibling shell task must preserve the control-request error");
    assert!(
        matches!(&error, AdapterError::Protocol(message) if message.contains("Task not found")),
        "expected the original protocol error, got {error:?}"
    );
    assert_eq!(stop_requests(&log).len(), 1, "the request was written once");
    assert!(
        !process_exited(&log),
        "the CLI owning a sibling background task must not be killed"
    );

    // The sibling stays mapped and cancellable on the same live CLI.
    cli.cancel_background_task(&handle, "tool-bg2")
        .await
        .expect("the sibling stop_task should still succeed");
    let cancelled = drain_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(
            event,
            NormalizedAgentEvent::BackgroundJobUpdated { job_id, status, .. }
                if job_id == "tool-bg2" && *status == BackgroundTaskStatus::Cancelled
        )
    })
    .await;
    assert!(
        job_updates(&cancelled).contains(&("tool-bg2".to_owned(), BackgroundTaskStatus::Cancelled)),
        "the sibling must reach its cancelled status: {cancelled:?}"
    );
    let requests = stop_requests(&log);
    assert_eq!(
        requests.len(),
        2,
        "two stop_task requests expected: {requests:?}"
    );
    assert_eq!(requests[0]["task_id"], json!("cli-task-bg"));
    assert_eq!(requests[1]["task_id"], json!("cli-task-bg2"));
    assert!(
        !process_exited(&log),
        "a successful sibling stop_task must not kill the CLI"
    );
}

// A silent CLI is bounded by the control timeout, then killed so the task is cancelled.
#[tokio::test]
async fn stop_task_timeout_kills_cli_and_cancels() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("stop-timeout.log");
    let cli = task_adapter(dir.path(), &log, "foreground", "none");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start timeout task turn");
    let _ = drain_until_task_registered(&mut rx).await;

    let outcome = tokio::time::timeout(
        Duration::from_secs(8),
        cli.cancel_background_task(&handle, "tool-fg"),
    )
    .await
    .expect("the adapter must bound its control request wait");
    outcome.expect("a silent CLI must be killed and the cancel must succeed");
    assert_eq!(stop_requests(&log).len(), 1, "the request was written once");
    assert!(
        process_exited(&log),
        "the CLI process must be terminated after the stop_task timeout"
    );
}

// A completed turn keeps its CLI runtime alive while a backgrounded shell task is live, and the
// task can still be cancelled afterwards; once the terminal task frame arrives idle reaping resumes.
#[tokio::test]
async fn completed_turn_keeps_live_background_task_runtime_until_task_terminates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("completed-background.log");
    let cli = task_adapter(dir.path(), &log, "background_completed", "success")
        .with_idle_reap_secs(Duration::ZERO);
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start completed background task turn");

    let completed = drain_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(event, NormalizedAgentEvent::TurnCompleted { .. })
    })
    .await;
    assert!(
        job_updates(&completed).contains(&("tool-bg".to_owned(), BackgroundTaskStatus::Running)),
        "the background task must still be live when the turn completes: {completed:?}"
    );

    cli.reap_idle_once().await;
    assert!(
        !process_exited(&log),
        "a runtime with a live backgrounded shell task must not be reaped"
    );

    let cancel_handle = braid_core::ports::TurnHandle {
        thread_id: handle.thread_id.clone(),
        turn_id: handle.turn_id.clone(),
        provider_session_id: None,
    };
    cli.cancel_background_task(&cancel_handle, "tool-bg")
        .await
        .expect("a completed turn's live background task must still be cancellable");
    let cancelled = drain_until(&mut rx, Duration::from_secs(5), |event| {
        matches!(
            event,
            NormalizedAgentEvent::BackgroundJobUpdated { job_id, status, .. }
                if job_id == "tool-bg" && *status == BackgroundTaskStatus::Cancelled
        )
    })
    .await;
    assert!(
        job_updates(&cancelled).contains(&("tool-bg".to_owned(), BackgroundTaskStatus::Cancelled)),
        "the task_notification must close the task as cancelled: {cancelled:?}"
    );

    cli.reap_idle_once().await;
    assert!(
        process_exited(&log),
        "idle reaping must resume once the terminal task frame dropped the correlation"
    );
}

// Only running tasks are cancellable, and an unmapped task id is rejected without writing.
#[tokio::test]
async fn can_cancel_requires_running_and_unknown_task_id_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("cancel-capability.log");
    let cli = task_adapter(dir.path(), &log, "foreground", "success");
    let running = BackgroundTaskSummary {
        task_id: "tool-fg".to_owned(),
        thread_id: "thread-test".to_owned(),
        turn_id: "turn-test".to_owned(),
        status: BackgroundTaskStatus::Running,
        ..BackgroundTaskSummary::default()
    };
    assert!(cli.can_cancel_background_task(&running));
    for status in [
        BackgroundTaskStatus::Completed,
        BackgroundTaskStatus::Failed,
        BackgroundTaskStatus::Cancelled,
    ] {
        let task = BackgroundTaskSummary {
            status,
            ..running.clone()
        };
        assert!(
            !cli.can_cancel_background_task(&task),
            "terminal tasks must not be cancellable"
        );
    }

    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start capability task turn");
    let _ = drain_until_task_registered(&mut rx).await;

    let error = cli
        .cancel_background_task(&handle, "tool-unknown")
        .await
        .expect_err("an unmapped task id must be rejected");
    assert!(
        matches!(error, AdapterError::Protocol(_)),
        "expected a protocol error, got {error:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        stop_requests(&log).is_empty(),
        "an unmapped task id must not write a control request"
    );
}

// A terminal `task_updated` patch emits the terminal job update and drops the task correlation,
// so a later stop request cannot reach a finished CLI task even without a notification frame.
#[tokio::test]
async fn terminal_task_updated_emits_status_and_drops_the_mapping() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("updated-terminal.log");
    let cli = task_adapter(dir.path(), &log, "updated_terminal", "success");
    let (tx, mut rx) = mpsc::channel(64);
    let handle = cli
        .start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start terminal update turn");

    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let updates = job_updates(&events);
    assert!(
        updates.contains(&("tool-bg".to_owned(), BackgroundTaskStatus::Completed)),
        "the terminal patch must publish the completed status: {events:?}"
    );

    let error = cli
        .cancel_background_task(&handle, "tool-bg")
        .await
        .expect_err("a finished task has no CLI mapping left to stop");
    assert!(
        matches!(&error, AdapterError::Protocol(message) if message.contains("tool-bg")),
        "expected a protocol error for the finished task, got {error:?}"
    );
    assert!(
        stop_requests(&log).is_empty(),
        "a finished task must not write a stop_task control request"
    );
}

// A resumed CLI replays a queued background-task notification as an internal turn: it emits
// `task_notification`, a fresh init and an empty success `result` before it starts the requested
// user turn. The replay result must not seal the real turn as an empty answer.
const REPLAY_FIXTURE: &str = r#"import { createInterface } from "node:readline";

const SESSION = "session-replay";

function emit(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

process.on("SIGTERM", () => process.exit(0));
process.on("SIGINT", () => process.exit(0));

let seen = false;
const lines = createInterface({ input: process.stdin, crlfDelay: Infinity });
lines.on("line", (line) => {
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  if (frame?.type !== "user" || seen) return;
  seen = true;
  emit({
    type: "system",
    subtype: "task_notification",
    task_id: "stale-cli-task",
    task_type: "local_bash",
    status: "completed",
    summary: "Background command completed (exit code 0)",
  });
  emit({ type: "system", subtype: "init", session_id: SESSION });
  emit({ type: "result", subtype: "success", result: "", session_id: SESSION });
  emit({ type: "system", subtype: "init", session_id: SESSION });
  emit({
    type: "assistant",
    message: { role: "assistant", content: [{ type: "text", text: "continued after replay" }] },
  });
  emit({
    type: "result",
    subtype: "success",
    result: "continued after replay",
    session_id: SESSION,
    usage: { input_tokens: 1, output_tokens: 2 },
  });
  setTimeout(() => process.exit(0), 20);
});
"#;

#[tokio::test]
async fn resumed_cli_replayed_task_notification_does_not_seal_the_turn_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture_path = dir.path().join("fake_claude_replay.mjs");
    std::fs::write(&fixture_path, REPLAY_FIXTURE).expect("write replay fixture");
    let cli =
        ClaudeCliAdapter::with_command("node", vec![fixture_path.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), Some("session-replay")), tx)
        .await
        .expect("start resumed replay turn");

    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let started = events
        .iter()
        .filter(|event| matches!(event, NormalizedAgentEvent::TurnStarted { .. }))
        .count();
    let completed = events
        .iter()
        .filter(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .count();
    assert_eq!(
        started, 1,
        "only the real execution starts the turn: {events:?}"
    );
    assert_eq!(
        completed, 1,
        "turn completes once after the real result: {events:?}"
    );
    assert!(
        events.iter().any(
            |event| matches!(event, NormalizedAgentEvent::TextDelta { text, .. }
                if text == "continued after replay")
        ),
        "the real execution output must stream: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::BackgroundJobUpdated { .. })),
        "an unmapped replayed notification must not update a background task: {events:?}"
    );
}

/// A fake CLI that reports context occupancy on its main assistant frame and the model window on
/// its result frame.
const CONTEXT_USAGE_FIXTURE: &str = r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function emit(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.type !== "user") return;
  emit({ type: "system", subtype: "init", session_id: "session-context", model: "claude-fake" });
  emit({
    type: "assistant",
    message: {
      id: "msg-1",
      role: "assistant",
      content: [{ type: "text", text: "hello" }],
      usage: {
        input_tokens: 100,
        cache_creation_input_tokens: 200,
        cache_read_input_tokens: 300,
        output_tokens: 40,
      },
    },
    session_id: "session-context",
  });
  emit({
    type: "result",
    subtype: "success",
    result: "done",
    session_id: "session-context",
    usage: { input_tokens: 5, output_tokens: 7 },
    modelUsage: {
      "aaa-other": { contextWindow: 100000 },
      "claude-fake": { contextWindow: 200000 },
    },
  });
});
"#;

#[tokio::test]
async fn claude_context_usage_emits_assistant_occupancy_with_result_model_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture_path = dir.path().join("fake_claude_context.mjs");
    std::fs::write(&fixture_path, CONTEXT_USAGE_FIXTURE).expect("write context fixture");
    let cli =
        ClaudeCliAdapter::with_command("node", vec![fixture_path.to_string_lossy().into_owned()]);
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start claude turn");

    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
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
    // Occupancy is the assistant frame's whole request (input + both caches + output), not the
    // result's own usage; the window comes from the row of the turn's selected model.
    assert_eq!(usage_updates, vec![(640, 200_000)], "events: {events:?}");
    let update_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::ContextUsageUpdated { .. }))
        .expect("context usage update");
    let completed_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        .expect("turn completion");
    assert!(
        update_index < completed_index,
        "context usage must precede turn completion: {events:?}"
    );
}

/// A resumed fake that streams a main assistant usage frame while its result omits the model
/// window. The first, non-resumed turn reports the window only.
const RESUMED_CONTEXT_USAGE_FIXTURE: &str = r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const resumed = process.argv.includes("--resume");
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function emit(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.type !== "user") return;
  emit({ type: "system", subtype: "init", session_id: "session-resumed", model: "claude-fake" });
  if (!resumed) {
    emit({
      type: "result",
      subtype: "success",
      result: "done",
      session_id: "session-resumed",
      usage: { input_tokens: 5, output_tokens: 7 },
      modelUsage: { "claude-fake": { contextWindow: 200000 } },
    });
    return;
  }
  emit({
    type: "assistant",
    message: {
      id: "msg-2",
      role: "assistant",
      content: [{ type: "text", text: "resumed" }],
      usage: {
        input_tokens: 1500,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 400,
        output_tokens: 100,
      },
    },
    session_id: "session-resumed",
  });
  emit({
    type: "result",
    subtype: "success",
    result: "resumed",
    session_id: "session-resumed",
    usage: { input_tokens: 3, output_tokens: 4 },
  });
});
"#;

#[tokio::test]
async fn claude_context_usage_reports_live_assistant_frame_with_cached_session_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture_path = dir.path().join("fake_claude_context_resumed.mjs");
    std::fs::write(&fixture_path, RESUMED_CONTEXT_USAGE_FIXTURE).expect("write fixture");
    let cli =
        ClaudeCliAdapter::with_command("node", vec![fixture_path.to_string_lossy().into_owned()]);

    // First turn learns the window from the result frame and falls back to the result's usage.
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), None), tx)
        .await
        .expect("start first claude turn");
    let first = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let first_updates: Vec<(u64, u64)> = first
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens,
                window_tokens,
            } => Some((*used_tokens, *window_tokens)),
            _ => None,
        })
        .collect();
    assert_eq!(first_updates, vec![(12, 200_000)], "events: {first:?}");

    // The resumed turn reuses the cached window, so its assistant frame publishes occupancy even
    // though the result carries neither `modelUsage` nor the occupancy.
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(ctx(dir.path(), Some("session-resumed")), tx)
        .await
        .expect("start resumed claude turn");
    let resumed = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    let resumed_updates: Vec<(u64, u64)> = resumed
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
        resumed_updates,
        vec![(2000, 200_000), (2000, 200_000)],
        "the assistant frame and the closing result both publish the assistant occupancy: {resumed:?}"
    );
}

#[tokio::test]
async fn claude_context_usage_skips_without_a_usable_model_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture_path = dir.path().join("fake_claude_context_windowless.mjs");
    std::fs::write(
        &fixture_path,
        r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const resumed = process.argv.includes("--resume");
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function emit(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.type !== "user") return;
  emit({ type: "system", subtype: "init", session_id: "session-windowless", model: "claude-fake" });
  emit({
    type: "assistant",
    message: {
      id: "msg-1",
      role: "assistant",
      content: [{ type: "text", text: "hello" }],
      usage: { input_tokens: 100, output_tokens: 20 },
    },
    session_id: "session-windowless",
  });
  emit({
    type: "result",
    subtype: "success",
    result: "done",
    session_id: "session-windowless",
    usage: { input_tokens: 5, output_tokens: 7 },
    modelUsage: resumed ? { "claude-fake": { contextWindow: 0 } } : undefined,
  });
});
"#,
    )
    .expect("write windowless fixture");
    let cli =
        ClaudeCliAdapter::with_command("node", vec![fixture_path.to_string_lossy().into_owned()]);

    for session in [None, Some("session-windowless")] {
        let (tx, mut rx) = mpsc::channel(64);
        cli.start_turn(ctx(dir.path(), session), tx)
            .await
            .expect("start claude turn");
        let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
        assert!(
            events
                .iter()
                .all(|event| !matches!(event, NormalizedAgentEvent::ContextUsageUpdated { .. })),
            "no usable model window must emit no context usage: {events:?}"
        );
    }
}

/// A fake CLI that reports the model window for the selected model, keyed by `--model`, so a
/// session resumed under another model never receives the previous model's limit.
const MODEL_SWITCH_CONTEXT_FIXTURE: &str = r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const args = process.argv.slice(2);
const model = args.includes("--model") ? args[args.indexOf("--model") + 1] : null;
const effort = args.includes("--effort") ? args[args.indexOf("--effort") + 1] : null;
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function emit(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
function assistant(usage) {
  emit({
    type: "assistant",
    message: { id: "msg", role: "assistant", content: [{ type: "text", text: "ok" }], usage },
    session_id: "session-switch",
  });
}
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.type !== "user") return;
  emit({ type: "system", subtype: "init", session_id: "session-switch", model });
  if (model === "claude-model-a") {
    emit({
      type: "result",
      subtype: "success",
      result: "done",
      session_id: "session-switch",
      usage: { input_tokens: 5, output_tokens: 7 },
      modelUsage: { "claude-model-a": { contextWindow: 200000 } },
    });
    return;
  }
  if (model === "claude-model-c") {
    assistant({ input_tokens: 300, output_tokens: 0 });
    emit({
      type: "result",
      subtype: "success",
      result: "done",
      session_id: "session-switch",
      usage: { input_tokens: 5, output_tokens: 7 },
      modelUsage: { "claude-haiku-4-5": { contextWindow: 150000 } },
    });
    return;
  }
  if (effort === "low") {
    assistant({ input_tokens: 400, output_tokens: 0 });
    emit({
      type: "result",
      subtype: "success",
      result: "done",
      session_id: "session-switch",
      usage: { input_tokens: 5, output_tokens: 7 },
      modelUsage: { "claude-haiku-4-5": { contextWindow: 150000 } },
    });
    return;
  }
  assistant({ input_tokens: 100, output_tokens: 20 });
  emit({
    type: "result",
    subtype: "success",
    result: "done",
    session_id: "session-switch",
    usage: { input_tokens: 5, output_tokens: 7 },
    modelUsage: { "claude-model-b": { contextWindow: 1000000 } },
  });
});
"#;

#[tokio::test]
async fn claude_context_usage_does_not_reuse_another_models_window_in_the_same_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture_path = dir.path().join("fake_claude_context_model_switch.mjs");
    std::fs::write(&fixture_path, MODEL_SWITCH_CONTEXT_FIXTURE).expect("write fixture");
    let cli =
        ClaudeCliAdapter::with_command("node", vec![fixture_path.to_string_lossy().into_owned()]);

    let usage_updates = |events: &[NormalizedAgentEvent]| -> Vec<(u64, u64)> {
        events
            .iter()
            .filter_map(|event| match event {
                NormalizedAgentEvent::ContextUsageUpdated {
                    used_tokens,
                    window_tokens,
                } => Some((*used_tokens, *window_tokens)),
                _ => None,
            })
            .collect()
    };

    // Turn 1: model A reports its 200k window, cached under (session, model A).
    let mut first = ctx(dir.path(), None);
    first.turn_id = "turn-a".to_owned();
    first.model = "claude-model-a".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(first, tx).await.expect("start model A turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert_eq!(
        usage_updates(&events),
        vec![(12, 200_000)],
        "model A publishes its own window: {events:?}"
    );

    // Turn 2: same session switched to model B. Its assistant frame must not reuse model A's
    // window; the final result reports model B's own 1M window.
    let mut second = ctx(dir.path(), Some("session-switch"));
    second.turn_id = "turn-b".to_owned();
    second.model = "claude-model-b".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(second, tx)
        .await
        .expect("start model B turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert_eq!(
        usage_updates(&events),
        vec![(120, 1_000_000)],
        "the assistant frame must not emit model A's window and the result publishes model B's: {events:?}"
    );

    // Turn 3: model C's result carries only another model's row (`claude-haiku-4-5`). A known
    // model must not borrow that row's limit, so nothing is emitted.
    let mut third = ctx(dir.path(), Some("session-switch"));
    third.turn_id = "turn-c".to_owned();
    third.model = "claude-model-c".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(third, tx).await.expect("start model C turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert!(
        usage_updates(&events).is_empty(),
        "a result naming only other models must not emit a borrowed window: {events:?}"
    );

    // Turn 4: back on model B, whose own window is cached, its assistant frame publishes live and
    // the result falls back to the same-session, same-model cache instead of the other model row.
    let mut fourth = ctx(dir.path(), Some("session-switch"));
    fourth.turn_id = "turn-b2".to_owned();
    fourth.model = "claude-model-b".to_owned();
    fourth.reasoning_effort = Some("low".to_owned());
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(fourth, tx)
        .await
        .expect("start second model B turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert_eq!(
        usage_updates(&events),
        vec![(400, 1_000_000), (400, 1_000_000)],
        "model B keeps its own cached window and ignores the other model row: {events:?}"
    );

    // Turn 5: model C again. Turn 3 must not have cached the other model's window under C, so its
    // assistant frame still publishes nothing.
    let mut fifth = ctx(dir.path(), Some("session-switch"));
    fifth.turn_id = "turn-c2".to_owned();
    fifth.model = "claude-model-c".to_owned();
    let (tx, mut rx) = mpsc::channel(64);
    cli.start_turn(fifth, tx)
        .await
        .expect("start second model C turn");
    let events = collect_to_completion(&mut rx, Duration::from_secs(5)).await;
    assert!(
        usage_updates(&events).is_empty(),
        "an unmatched model result must not pollute model C's cache for later turns: {events:?}"
    );
}
