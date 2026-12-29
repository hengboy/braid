//! Mandatory live smoke suite for the real, locally installed agent CLIs.
//!
//! Every test here is `#[ignore]` and must be invoked only with the live opt-in:
//! `BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture`.
//! A missing or unauthenticated CLI is an explicit failure, never a skip.

use std::process::Command as StdCommand;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use braid_adapters::antigravity::AntigravityAdapter;
use braid_adapters::claude_cli::ClaudeCliAdapter;
use braid_adapters::codex::CodexAdapter;
use braid_adapters::opencode::OpenCodeAdapter;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, TurnContext, TurnHandle};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalOutcome, InteractionMode, PermissionMode, UserMessage,
};
use braid_protocol::host::ProviderHealthStatus;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};

const TURN_DEADLINE: Duration = Duration::from_secs(180);

fn require_live_opt_in() {
    match std::env::var("BRAID_LIVE_CLI_SMOKE").as_deref() {
        Ok("1") => {}
        other => panic!(
            "live CLI smoke disabled (BRAID_LIVE_CLI_SMOKE={other:?}); run: BRAID_LIVE_CLI_SMOKE=1 cargo test -p braid-adapters --test live_cli_smoke -- --ignored --nocapture"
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

#[cfg(unix)]
fn process_matches(marker: &str) -> bool {
    StdCommand::new("pgrep")
        .arg("-f")
        .arg(marker)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[derive(Default)]
struct Evidence {
    approvals: usize,
    text_len: usize,
    tool_events: Vec<String>,
    completed: bool,
}

impl Evidence {
    fn has_output(&self) -> bool {
        self.text_len > 0 || !self.tool_events.is_empty()
    }
}

/// Runs one live turn to completion, answering supervised approval gates in-line.
async fn collect_turn<A: ProviderAdapter>(
    adapter: &A,
    handle: &TurnHandle,
    rx: &mut mpsc::Receiver<NormalizedAgentEvent>,
    provider: &str,
    evidence: &mut Evidence,
) {
    let deadline = Instant::now() + TURN_DEADLINE;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            panic!("timed out waiting for {provider} turn");
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(event)) => match event {
                NormalizedAgentEvent::ApprovalRequested {
                    request_id,
                    kind,
                    request,
                } => {
                    assert!(
                        request.tool_name.is_some() || request.command.is_some(),
                        "{provider} supervised approval lacked a tool/command: {request:?}"
                    );
                    eprintln!("[live:{provider}] approval kind={kind:?} id={request_id}");
                    adapter
                        .respond_approval(
                            handle,
                            &request_id,
                            ApprovalDecision {
                                outcome: ApprovalOutcome::Approved,
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap_or_else(|e| panic!("{provider} respond_approval failed: {e}"));
                    evidence.approvals += 1;
                }
                NormalizedAgentEvent::AuthRequired { message } => {
                    panic!("{provider} live CLI requires authentication: {message}")
                }
                NormalizedAgentEvent::TurnFailed {
                    error_code,
                    message,
                } => {
                    panic!("{provider} turn failed: code={error_code} message={message}")
                }
                NormalizedAgentEvent::TextDelta { text, .. } => evidence.text_len += text.len(),
                NormalizedAgentEvent::ToolStarted { tool_call_id, .. }
                | NormalizedAgentEvent::ToolOutput { tool_call_id, .. }
                | NormalizedAgentEvent::ToolCompleted { tool_call_id, .. } => {
                    evidence.tool_events.push(tool_call_id)
                }
                NormalizedAgentEvent::TurnCompleted { .. } => {
                    evidence.completed = true;
                    return;
                }
                _ => {}
            },
            Ok(None) => return,
            Err(_) => panic!("timed out waiting for {provider} turn"),
        }
    }
}

/// Cancellation half: start a long-running shell turn, cancel it, verify no residual
/// child process and no post-cancel `TurnCompleted`.
async fn cancel_half<A: ProviderAdapter>(adapter: &A, provider: &str, model: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let marker = format!("braid-live-cancel-{}", unique_nonce("cancel"));
    let ctx = TurnContext {
        thread_id: format!("live-{provider}-cancel-thread"),
        turn_id: format!("live-{provider}-cancel-turn"),
        provider_session_id: None,
        user_message: UserMessage {
            text: format!(
                "Run the shell command `sleep 60 # {marker}` and then reply when it finishes."
            ),
            attachments: Vec::new(),
        },
        model: model.to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.path().to_path_buf(),
        env: Vec::new(),
        resolved_attachments: vec![],
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: false,
    };
    let (tx, mut rx) = mpsc::channel::<NormalizedAgentEvent>(64);
    let handle = adapter
        .start_turn(ctx, tx)
        .await
        .unwrap_or_else(|e| panic!("{provider} cancel-half start_turn failed: {e}"));

    let start_deadline = Instant::now() + Duration::from_secs(30);
    let mut saw_started = false;
    loop {
        let remaining = start_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            panic!("timed out waiting for {provider} cancellation turn to start");
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(NormalizedAgentEvent::TurnStarted { .. })) => {
                saw_started = true;
                break;
            }
            Ok(Some(NormalizedAgentEvent::ApprovalRequested { request_id, .. })) => {
                adapter
                    .respond_approval(
                        &handle,
                        &request_id,
                        ApprovalDecision {
                            outcome: ApprovalOutcome::Approved,
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap_or_else(|e| {
                        panic!("{provider} cancel-half respond_approval failed: {e}")
                    });
            }
            Ok(Some(NormalizedAgentEvent::AuthRequired { message })) => {
                panic!("{provider} live CLI requires authentication: {message}")
            }
            Ok(Some(NormalizedAgentEvent::TurnFailed {
                error_code,
                message,
            })) => {
                panic!("{provider} cancel-half turn failed: code={error_code} message={message}")
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => panic!("timed out waiting for {provider} cancellation turn to start"),
        }
    }
    assert!(saw_started, "{provider} cancellation turn never started");

    // Bounded grace so the requested `sleep` child exists before cancellation.
    let grace = Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = grace.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(NormalizedAgentEvent::ApprovalRequested { request_id, .. })) => {
                adapter
                    .respond_approval(
                        &handle,
                        &request_id,
                        ApprovalDecision {
                            outcome: ApprovalOutcome::Approved,
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap_or_else(|e| {
                        panic!("{provider} cancel-half respond_approval failed: {e}")
                    });
            }
            Ok(Some(NormalizedAgentEvent::TurnCompleted { .. })) => {
                panic!("{provider} cancellation turn completed before cancel")
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }

    adapter
        .cancel(&handle)
        .await
        .unwrap_or_else(|e| panic!("{provider} cancel failed: {e}"));

    #[cfg(unix)]
    {
        let gone = Instant::now() + Duration::from_secs(5);
        while process_matches(&marker) {
            if gone.saturating_duration_since(Instant::now()).is_zero() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            !process_matches(&marker),
            "residual child process after {provider} cancel: {marker}"
        );
    }
    #[cfg(not(unix))]
    {
        eprintln!("[live:{provider}] pgrep residual-process assertion skipped on non-Unix");
    }

    let after = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = after.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match timeout(remaining, rx.recv()).await {
            Ok(Some(NormalizedAgentEvent::TurnCompleted { .. })) => {
                panic!("{provider} TurnCompleted arrived after cancel")
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
}

async fn run_suite<A: ProviderAdapter>(adapter: A, provider: &str, model: &str) {
    let health = adapter.probe_health().await;
    match health.status {
        ProviderHealthStatus::Ready => {}
        ProviderHealthStatus::NotInstalled
        | ProviderHealthStatus::Unauthenticated
        | ProviderHealthStatus::Error
        | ProviderHealthStatus::Unknown => panic!(
            "{provider} live CLI not ready: status={:?} detail={:?}",
            health.status, health.detail
        ),
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let nonce = unique_nonce("stream");
    let ctx = TurnContext {
        thread_id: format!("live-{provider}-thread"),
        turn_id: format!("live-{provider}-turn"),
        provider_session_id: None,
        user_message: UserMessage {
            text: format!(
                "Create a file named braid-live-{nonce}.txt in the working directory containing the text braid-live-{nonce}, then reply with the file path and its contents."
            ),
            attachments: Vec::new(),
        },
        model: model.to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.path().to_path_buf(),
        env: Vec::new(),
        resolved_attachments: vec![],
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: false,
    };
    assert_eq!(
        ctx.permission_mode,
        PermissionMode::Supervised,
        "{provider} live turn must be supervised"
    );

    let (tx, mut rx) = mpsc::channel::<NormalizedAgentEvent>(64);
    let handle = adapter
        .start_turn(ctx, tx)
        .await
        .unwrap_or_else(|e| panic!("{provider} start_turn failed: {e}"));

    let mut evidence = Evidence::default();
    collect_turn(&adapter, &handle, &mut rx, provider, &mut evidence).await;

    eprintln!(
        "[live:{provider}] model={model} approvals={} text_len={} tool_events={} completed={}",
        evidence.approvals,
        evidence.text_len,
        evidence.tool_events.len(),
        evidence.completed
    );

    assert!(
        evidence.approvals >= 1,
        "supervised approval round-trip did not occur for {provider}"
    );
    assert!(
        evidence.has_output(),
        "{provider} produced neither text nor tool output"
    );
    assert!(
        evidence.completed,
        "{provider} turn did not reach TurnCompleted"
    );

    cancel_half(&adapter, provider, model).await;
}

#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and authenticated local CLI binaries"]
async fn codex_live_streaming_and_supervised_approval() {
    require_live_opt_in();
    let adapter = CodexAdapter::new();
    let models = adapter
        .list_models()
        .await
        .unwrap_or_else(|error| panic!("codex list_models failed: {error}"));
    let luna = models
        .iter()
        .find(|descriptor| descriptor.model_id == "gpt-6-luna")
        .unwrap_or_else(|| {
            panic!(
                "codex catalog did not report gpt-6-luna: {:?}",
                models
                    .iter()
                    .map(|descriptor| descriptor.model_id.as_str())
                    .collect::<Vec<_>>()
            )
        });
    assert_eq!(
        luna.default_reasoning_effort.as_deref(),
        Some("medium"),
        "codex gpt-6-luna default effort: {luna:?}"
    );
    for effort in ["medium", "max"] {
        assert!(
            luna.reasoning_efforts
                .iter()
                .any(|value| value.as_str() == effort),
            "codex gpt-6-luna must support {effort}: {luna:?}"
        );
    }
    run_suite(adapter, "codex", "gpt-6-luna").await;
}

#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and authenticated local CLI binaries"]
async fn claude_live_streaming_and_supervised_approval() {
    require_live_opt_in();
    let adapter = ClaudeCliAdapter::new();
    let models = adapter
        .list_models()
        .await
        .unwrap_or_else(|error| panic!("claude list_models failed: {error}"));
    let haiku = models
        .iter()
        .find(|descriptor| descriptor.model_id == "claude-haiku-5-5")
        .unwrap_or_else(|| {
            panic!(
                "claude catalog did not report claude-haiku-5-5: {:?}",
                models
                    .iter()
                    .map(|descriptor| descriptor.model_id.as_str())
                    .collect::<Vec<_>>()
            )
        });
    assert_eq!(
        haiku.default_reasoning_effort.as_deref(),
        Some("medium"),
        "claude claude-haiku-5-5 default effort: {haiku:?}"
    );
    for effort in ["medium", "max"] {
        assert!(
            haiku
                .reasoning_efforts
                .iter()
                .any(|value| value.as_str() == effort),
            "claude claude-haiku-5-5 must support {effort}: {haiku:?}"
        );
    }
    run_suite(adapter, "claude", "claude-haiku-5-5").await;
}

/// AC-016: the real `claude` CLI must accept Plan + Supervised as orthogonal flags and still
/// finish a turn; this is the combination that used to lose `--permission-prompts host`.
#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and authenticated local claude CLI"]
async fn claude_live_plan_and_supervised_flags_are_accepted() {
    require_live_opt_in();
    let adapter = ClaudeCliAdapter::new();
    let health = adapter.probe_health().await;
    assert_eq!(
        health.status,
        ProviderHealthStatus::Ready,
        "claude live CLI not ready: status={:?} detail={:?}",
        health.status,
        health.detail
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = TurnContext {
        thread_id: "live-claude-plan-thread".to_owned(),
        turn_id: "live-claude-plan-turn".to_owned(),
        provider_session_id: None,
        user_message: UserMessage {
            text: "Reply with exactly the word PLAN. Do not use any tools.".to_owned(),
            attachments: Vec::new(),
        },
        model: "claude-haiku-5-5".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Plan,
        cwd: dir.path().to_path_buf(),
        env: Vec::new(),
        resolved_attachments: vec![],
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: false,
    };
    assert_eq!(ctx.permission_mode, PermissionMode::Supervised);
    assert_eq!(ctx.interaction_mode, InteractionMode::Plan);

    let (tx, mut rx) = mpsc::channel::<NormalizedAgentEvent>(64);
    let handle = adapter
        .start_turn(ctx, tx)
        .await
        .unwrap_or_else(|e| panic!("claude plan+supervised start_turn failed: {e}"));
    let mut evidence = Evidence::default();
    collect_turn(&adapter, &handle, &mut rx, "claude", &mut evidence).await;
    assert!(
        evidence.completed,
        "claude Plan+Supervised turn did not reach TurnCompleted"
    );
    assert!(
        evidence.has_output(),
        "claude Plan+Supervised turn produced neither text nor tool output"
    );
    eprintln!(
        "[live:claude] plan+supervised accepted: approved={} text_len={} completed={}",
        evidence.approvals, evidence.text_len, evidence.completed
    );
}

#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and authenticated local opencode CLI"]
async fn opencode_live_streaming_and_supervised_approval() {
    require_live_opt_in();
    let adapter = OpenCodeAdapter::new();
    let models = adapter
        .list_models()
        .await
        .unwrap_or_else(|e| panic!("opencode list_models failed: {e}"));
    let model = models
        .iter()
        .find(|descriptor| descriptor.model_id == "gateway/deepseek-v4.1-flash")
        .unwrap_or_else(|| {
            panic!(
                "opencode catalog did not report gateway/deepseek-v4.1-flash; ids: {:?}",
                models
                    .iter()
                    .map(|descriptor| descriptor.model_id.as_str())
                    .collect::<Vec<_>>()
            )
        });
    assert!(
        !model.display_name.trim().is_empty(),
        "opencode deepseek catalog entry has an empty display name"
    );
    assert!(
        !model.reasoning_efforts.is_empty(),
        "opencode deepseek catalog entry has no variant ids as reasoning efforts"
    );
    eprintln!(
        "[live:opencode] catalog model={} display={} efforts={:?}",
        model.model_id, model.display_name, model.reasoning_efforts
    );
    run_suite(adapter, "opencode", "gateway/deepseek-v4.1-flash").await;
}

#[tokio::test]
#[ignore = "requires BRAID_LIVE_CLI_SMOKE=1 and authenticated local agy CLI"]
async fn antigravity_live_streaming_and_supervised_approval() {
    require_live_opt_in();
    let adapter = AntigravityAdapter::new();
    let models = adapter
        .list_models()
        .await
        .unwrap_or_else(|e| panic!("antigravity list_models failed: {e}"));
    let model = models
        .iter()
        .find(|descriptor| descriptor.model_id == "gemini-4-neon")
        .unwrap_or_else(|| {
            panic!(
                "antigravity catalog did not report gemini-4-neon; ids: {:?}",
                models
                    .iter()
                    .map(|descriptor| descriptor.model_id.as_str())
                    .collect::<Vec<_>>()
            )
        });
    assert!(
        !model.display_name.trim().is_empty(),
        "antigravity catalog entry has an empty display name"
    );
    assert!(
        !model.reasoning_efforts.is_empty(),
        "antigravity gemini-4-neon entry has no reasoning efforts"
    );
    eprintln!(
        "[live:antigravity] catalog model={} display={} efforts={:?}",
        model.model_id, model.display_name, model.reasoning_efforts
    );
    run_suite(adapter, "antigravity", &model.model_id).await;
}
