//! Behavior tests for the built-in `AntigravityAdapter` against a deterministic fake `agy` CLI.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use braid_adapters::acp::browser_mcp::{
    self, BrowserMcpAccess, BrowserMcpBinding, BrowserMcpProvider,
};
use braid_adapters::antigravity::AntigravityAdapter;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, SteerInput, TurnContext, TurnHandle,
    UserInputAnswers, WaitOutcome,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, InteractionMode, PermissionMode,
    ToolCallStatus, TurnWaitKind, UserMessage,
};
use braid_protocol::host::ProviderHealthStatus;
use serde_json::{Value, json};
use tokio::sync::mpsc;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_antigravity_acp.mjs")
}

fn fake_adapter(env: Vec<(String, String)>) -> AntigravityAdapter {
    let script = fixture().to_string_lossy().into_owned();
    AntigravityAdapter::new()
        .with_program(
            "node",
            vec![script.clone(), "acp".to_owned()],
            vec![script.clone(), "--version".to_owned()],
            vec![script, "models".to_owned()],
        )
        .with_env(env)
}

fn watchdog_adapter() -> AntigravityAdapter {
    fake_adapter(Vec::new()).with_watchdog_timeouts(
        Duration::from_millis(150),
        Duration::from_millis(150),
        Duration::from_millis(150),
    )
}

struct ForkBrowserProvider;

impl BrowserMcpProvider for ForkBrowserProvider {
    fn issue_access<'a>(
        &'a self,
        binding: &'a BrowserMcpBinding,
    ) -> Pin<Box<dyn Future<Output = Option<BrowserMcpAccess>> + Send + 'a>> {
        let granted = binding.thread_id.is_none();
        Box::pin(async move {
            granted.then(|| BrowserMcpAccess {
                base_url: "http://127.0.0.1:7420".to_owned(),
                token: "scoped-token".to_owned(),
                actor: "antigravity".to_owned(),
                project_id: Some("project-1".to_owned()),
                thread_id: binding.thread_id.clone(),
                subagent_id: None,
                restricted_browser_only: false,
                session_ids: Vec::new(),
                expires_at_ms: None,
            })
        })
    }
}

fn failure_code(events: &[NormalizedAgentEvent]) -> Option<&str> {
    events.iter().find_map(|event| match event {
        NormalizedAgentEvent::TurnFailed { error_code, .. } => Some(error_code.as_str()),
        _ => None,
    })
}

fn wait_started(
    events: &[NormalizedAgentEvent],
) -> Option<(&str, TurnWaitKind, &str, &[String], i64)> {
    events.iter().find_map(|event| match event {
        NormalizedAgentEvent::WaitStarted {
            wait_id,
            kind,
            summary,
            references,
            deadline_at,
        } => Some((
            wait_id.as_str(),
            *kind,
            summary.as_str(),
            references.as_slice(),
            *deadline_at,
        )),
        _ => None,
    })
}

fn wait_updates(events: &[NormalizedAgentEvent]) -> Vec<(TurnWaitKind, &str, &[String])> {
    events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::WaitUpdated {
                kind,
                summary,
                references,
                ..
            } => Some((*kind, summary.as_str(), references.as_slice())),
            _ => None,
        })
        .collect()
}

fn wait_ended(events: &[NormalizedAgentEvent]) -> Option<(&str, WaitOutcome)> {
    events.iter().find_map(|event| match event {
        NormalizedAgentEvent::WaitEnded { wait_id, outcome } => Some((wait_id.as_str(), *outcome)),
        _ => None,
    })
}

fn log_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read log {}: {error}", path.display()))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("valid log json"))
        .collect()
}

fn make_ctx(dir: &Path, log: &Path) -> TurnContext {
    TurnContext {
        thread_id: "thread-agy".to_owned(),
        turn_id: "turn-agy".to_owned(),
        provider_session_id: None,
        user_message: UserMessage {
            text: "edit file".to_owned(),
            attachments: Vec::new(),
        },
        model: "claude-opus-5-5".to_owned(),
        reasoning_effort: Some("medium".to_owned()),
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.to_path_buf(),
        env: vec![(
            "FAKE_AGY_LOG".to_owned(),
            log.to_string_lossy().into_owned(),
        )],
        resolved_attachments: Vec::new(),
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: false,
    }
}

async fn run_turn(
    adapter: &AntigravityAdapter,
    ctx: TurnContext,
    decision: Option<ApprovalDecision>,
) -> (TurnHandle, Vec<NormalizedAgentEvent>) {
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter.start_turn(ctx, tx).await.expect("start agy turn");
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if let NormalizedAgentEvent::ApprovalRequested { request_id, .. } = &event
                && let Some(decision) = &decision
            {
                adapter
                    .respond_approval(&handle, request_id, decision.clone())
                    .await
                    .expect("respond approval");
            }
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
    .expect("turn should finish");
    (handle, events)
}

#[tokio::test]
async fn antigravity_capabilities_and_health_and_grouped_models() {
    let adapter = fake_adapter(Vec::new());
    assert_eq!(adapter.provider_id(), "antigravity");

    let caps = adapter.capabilities();
    assert!(caps.supports_active_steering);
    assert!(caps.supports_active_approval);
    assert!(caps.supports_reasoning_effort);
    assert!(caps.supports_plan_mode);
    assert!(caps.supports_session_resume);
    assert!(caps.supports_session_fork);
    assert!(caps.supports_agent_extensions);
    assert!(!caps.supports_subagent_events);
    assert_eq!(
        caps.permission_modes,
        vec![
            PermissionMode::Supervised,
            PermissionMode::AutoAcceptEdits,
            PermissionMode::FullAccess,
        ]
    );

    let health = adapter.probe_health().await;
    assert_eq!(health.status, ProviderHealthStatus::Ready);
    assert_eq!(health.detail.as_deref(), Some("1.5.27"));

    let models = adapter.list_models().await.expect("list models");
    let ids: Vec<&str> = models.iter().map(|m| m.model_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-pro-orchestrator-neon",
            "claude-opus-5-5",
        ]
    );
    assert_eq!(
        models[0].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );
    assert_eq!(models[0].default_reasoning_effort.as_deref(), Some("high"));
    assert_eq!(models[3].reasoning_efforts, vec!["low", "medium", "high"]);
}

#[tokio::test]
async fn antigravity_probe_reports_unauthenticated_when_cli_requires_login() {
    let adapter = fake_adapter(vec![("FAKE_AGY_UNAUTH".to_owned(), "1".to_owned())]);
    let health = adapter.probe_health().await;
    assert_eq!(health.status, ProviderHealthStatus::Unauthenticated);
}

#[tokio::test]
async fn antigravity_applies_model_effort_permission_and_emits_diff_and_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("normal.log");
    let adapter = fake_adapter(Vec::new());
    let ctx = make_ctx(dir.path(), &log);

    let (_handle, events) = run_turn(
        &adapter,
        ctx,
        Some(ApprovalDecision {
            outcome: ApprovalOutcome::Approved,
            ..Default::default()
        }),
    )
    .await;

    assert!(events.iter().any(|e| matches!(
        e,
        NormalizedAgentEvent::ReasoningDelta { text, .. } if text == "planning edits"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        NormalizedAgentEvent::TextDelta { text, .. } if text == "ok:claude-opus-5-5:medium:default"
    )));

    let tool = events.iter().find_map(|e| match e {
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id,
            status,
            exit_code,
            metadata,
            ..
        } if tool_call_id == "call-1" => Some((*status, *exit_code, metadata.clone())),
        _ => None,
    });
    let (status, exit_code, metadata) = tool.expect("tool call-1 completed");
    assert_eq!(status, ToolCallStatus::Completed);
    assert_eq!(exit_code, Some(0));
    let files = &metadata.expect("diff metadata").files;
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "/tmp/agy-out.txt");
    assert_eq!(files[0].additions, Some(2));
    assert_eq!(files[0].deletions, Some(1));

    let usage = events.iter().find_map(|e| match e {
        NormalizedAgentEvent::TurnCompleted { usage } => usage.clone(),
        _ => None,
    });
    let usage = usage.expect("usage populated");
    assert_eq!(usage.input_tokens, 210);
    assert_eq!(usage.output_tokens, 45);
    assert_eq!(usage.total_tokens, 255);

    let entries = log_lines(&log);
    let reply = entries
        .iter()
        .find_map(|entry| entry.get("permission_reply"))
        .expect("permission reply logged");
    assert_eq!(
        reply,
        &json!({ "outcome": "selected", "optionId": "allow" })
    );
}

#[tokio::test]
async fn antigravity_resume_handshake_usage_update_publishes_context_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("resume-usage.log");
    let adapter = fake_adapter(Vec::new());
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.provider_session_id = Some("agy-session-1".to_owned());

    let (_handle, events) = run_turn(
        &adapter,
        ctx,
        Some(ApprovalDecision {
            outcome: ApprovalOutcome::Approved,
            ..Default::default()
        }),
    )
    .await;

    let context = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::ContextUsageUpdated {
                used_tokens,
                window_tokens,
            } => Some((*used_tokens, *window_tokens)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        context,
        vec![(0, 1_048_576)],
        "the usage_update sent before the session/resume response must publish once the runtime exists: {events:?}"
    );
    assert!(
        log_lines(&log)
            .iter()
            .any(|entry| entry.get("method").and_then(Value::as_str) == Some("session/resume")),
        "the turn must resume the provider session"
    );
}

#[tokio::test]
async fn antigravity_maps_auto_accept_edits_plan_and_full_access_modes() {
    let dir = tempfile::tempdir().expect("tempdir");

    // AutoAcceptEdits -> session/set_mode("accept-edits"), no user approval needed
    let log_edits = dir.path().join("edits.log");
    let adapter = fake_adapter(Vec::new());
    let mut ctx = make_ctx(dir.path(), &log_edits);
    ctx.permission_mode = PermissionMode::AutoAcceptEdits;
    let (_handle, events) = run_turn(&adapter, ctx, None).await;
    assert!(events.iter().any(|e| matches!(
        e,
        NormalizedAgentEvent::TextDelta { text, .. } if text.ends_with(":accept-edits")
    )));

    // Plan interaction mode -> session/set_mode("plan")
    let log_plan = dir.path().join("plan.log");
    let mut plan_ctx = make_ctx(dir.path(), &log_plan);
    plan_ctx.interaction_mode = InteractionMode::Plan;
    let (_handle, plan_events) = run_turn(&adapter, plan_ctx, None).await;
    assert!(plan_events.iter().any(|e| matches!(
        e,
        NormalizedAgentEvent::TextDelta { text, .. } if text.ends_with(":plan")
    )));

    // FullAccess -> appends --dangerously-skip-permissions
    let log_full = dir.path().join("full.log");
    let mut full_ctx = make_ctx(dir.path(), &log_full);
    full_ctx.permission_mode = PermissionMode::FullAccess;
    let (_handle, full_events) = run_turn(&adapter, full_ctx, None).await;
    assert!(
        full_events
            .iter()
            .any(|e| matches!(e, NormalizedAgentEvent::TurnCompleted { .. }))
    );
    let argv = log_lines(&log_full)
        .into_iter()
        .find_map(|entry| entry.get("argv").and_then(Value::as_array).cloned())
        .expect("argv logged");
    assert!(
        argv.iter()
            .any(|arg| arg.as_str() == Some("--dangerously-skip-permissions")),
        "full access must pass --dangerously-skip-permissions: {argv:?}"
    );
}

#[tokio::test]
async fn antigravity_form_elicitation_surfaces_question_and_returns_answers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("question.log");
    let adapter = fake_adapter(Vec::new());
    let mut ctx = make_ctx(dir.path(), &log);
    // The reproducing session ran in full access: a clarifying question must still reach the user
    // instead of being auto-approved like a tool permission.
    ctx.permission_mode = PermissionMode::FullAccess;
    ctx.env
        .push(("FAKE_AGY_QUESTION".to_owned(), "1".to_owned()));

    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter.start_turn(ctx, tx).await.expect("start agy turn");
    let mut events = Vec::new();
    let mut answered = false;
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if let NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind,
                request,
            } = &event
                && *kind == ApprovalKind::UserInputQuestion
            {
                assert_eq!(request_id, "question-1");
                assert_eq!(
                    request.payload["message"],
                    json!("The agent has 2 questions.")
                );
                let questions = request.payload["questions"]
                    .as_array()
                    .expect("question fields");
                assert_eq!(
                    questions
                        .iter()
                        .map(|question| question["id"].as_str().expect("question id"))
                        .collect::<Vec<_>>(),
                    vec!["q1", "q2"]
                );
                assert_eq!(questions[0]["text"], json!("Which architecture?"));
                assert_eq!(questions[0]["multiSelect"], json!(false));
                assert_eq!(questions[0]["isOther"], json!(true));
                assert_eq!(
                    questions[0]["options"][0],
                    json!({ "value": "opt_a", "label": "Option A" })
                );
                assert_eq!(questions[1]["multiSelect"], json!(true));
                assert_eq!(questions[1]["isOther"], json!(true));
                assert_eq!(questions[1]["options"][1]["value"], json!("draw"));
                adapter
                    .respond_user_input(
                        &handle,
                        request_id,
                        UserInputAnswers {
                            answers: vec!["custom note".into(), "grab".into()],
                            groups: vec![
                                vec!["custom note".into()],
                                vec!["grab".into(), "draw".into()],
                            ],
                        },
                    )
                    .await
                    .expect("respond to question");
                answered = true;
            }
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
    .expect("question turn should finish");
    assert!(
        answered,
        "question must surface before completing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. }
                if text == "answers::custom note:grab+draw"
        )),
        "answers must reach the agent: {events:?}"
    );

    let entries = log_lines(&log);
    let init = entries
        .iter()
        .find_map(|entry| entry.get("initialize_params"))
        .expect("initialize params logged");
    assert!(
        init.pointer("/clientCapabilities/elicitation/form")
            .is_some(),
        "initialize must advertise form elicitation: {init}"
    );
    let result = entries
        .iter()
        .find_map(|entry| entry.get("elicitation_result"))
        .expect("elicitation result logged");
    assert_eq!(
        result,
        &json!({
            "action": "accept",
            "content": {
                "q1_other": "custom note",
                "q2": ["grab", "draw"],
            },
        })
    );
}

#[tokio::test]
async fn antigravity_supports_session_fork_and_merged_active_steering() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("steer.log");
    let adapter = fake_adapter(vec![(
        "FAKE_AGY_LOG".to_owned(),
        log.to_string_lossy().into_owned(),
    )]);
    browser_mcp::install_provider(Arc::new(ForkBrowserProvider));

    // First verify fork_session returns a new forked session id and runs in the supplied cwd.
    let forked = adapter
        .fork_session("agy-session-1", dir.path())
        .await
        .expect("fork session");
    browser_mcp::clear_provider();
    assert_eq!(forked, "agy-session-1-fork-1");
    let entries = log_lines(&log);
    let fork_params = entries
        .iter()
        .find_map(|entry| {
            (entry.get("method").and_then(Value::as_str) == Some("session/fork"))
                .then(|| entry.get("params").cloned())
                .flatten()
        })
        .expect("fork request logged");
    assert!(
        fork_params["mcpServers"]
            .as_array()
            .is_some_and(|servers| servers
                .iter()
                .any(|server| server["name"].as_str() == Some("braid-browser"))),
        "fork must carry braid-browser mcpServers: {fork_params}"
    );
    let expected_cwd = std::fs::canonicalize(dir.path()).expect("canonical tempdir");
    assert!(
        entries.iter().any(|entry| {
            entry
                .get("cwd")
                .and_then(Value::as_str)
                .and_then(|cwd| std::fs::canonicalize(cwd).ok())
                .is_some_and(|cwd| cwd == expected_cwd)
        }),
        "fork process must run in the supplied cwd: {entries:?}"
    );

    // Next verify merged steering: superseded prompt's early end_turn acknowledgement must not
    // close the turn before the steered prompt's real completion arrives.
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env.push(("FAKE_AGY_STEER".to_owned(), "1".to_owned()));
    let (tx, mut rx) = mpsc::channel(64);
    let handle = adapter.start_turn(ctx, tx).await.expect("start steer turn");

    // Wait for initial reasoning chunk to confirm turn is active.
    let first_event = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(event @ NormalizedAgentEvent::ReasoningDelta { .. }) => return event,
                Some(_) => {}
                None => panic!("channel closed before reasoning chunk"),
            }
        }
    })
    .await
    .expect("reasoning chunk timeout");
    assert!(matches!(
        first_event,
        NormalizedAgentEvent::ReasoningDelta { .. }
    ));

    let ack = adapter
        .steer_turn(
            &handle,
            SteerInput {
                text: "add one more detail".to_owned(),
                attachments: Vec::new(),
                resolved_attachments: Vec::new(),
            },
        )
        .await
        .expect("steer turn");
    assert!(ack.accepted);

    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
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
    .expect("steered turn should complete");

    assert!(
        events.iter().any(|e| matches!(
            e,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "merged-steered-answer"
        )),
        "steered answer must arrive before turn completion: {events:?}"
    );
    let usage = events.iter().find_map(|e| match e {
        NormalizedAgentEvent::TurnCompleted { usage } => usage.clone(),
        _ => None,
    });
    assert_eq!(
        usage.expect("steered turn usage").total_tokens,
        360,
        "only the final steered prompt response should complete the turn"
    );
}

#[tokio::test]
async fn antigravity_background_command_wait_suspends_the_watchdog() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("background-command.log");
    let adapter = watchdog_adapter();
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env.push((
        "FAKE_AGY_BACKGROUND_COMMAND_WAIT_MS".to_owned(),
        "450".to_owned(),
    ));

    let (_handle, events) = run_turn(&adapter, ctx, None).await;

    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "background command wait must complete the turn: {events:?}"
    );
    assert!(
        failure_code(&events).is_none(),
        "background command wait must not fail the turn: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "background command done"
        )),
        "background command completion text must arrive: {events:?}"
    );

    let (wait_id, kind, summary, references, deadline_at) =
        wait_started(&events).unwrap_or_else(|| panic!("wait must start: {events:?}"));
    assert_eq!(kind, TurnWaitKind::BackgroundCommand);
    assert_eq!(summary, "Waiting for background command");
    assert_eq!(references, ["call-bg".to_owned()]);
    assert!(deadline_at > 0);
    let (ended_id, outcome) =
        wait_ended(&events).unwrap_or_else(|| panic!("wait must end: {events:?}"));
    assert_eq!(ended_id, wait_id);
    assert_eq!(outcome, WaitOutcome::Completed);
}

#[tokio::test]
async fn antigravity_service_command_wait_is_not_tracked_as_a_background_wait() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("service-command.log");
    let adapter = fake_adapter(Vec::new());
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env.push((
        "FAKE_AGY_SERVICE_COMMAND_WAIT_MS".to_owned(),
        "450".to_owned(),
    ));

    let (_handle, events) = run_turn(&adapter, ctx, None).await;

    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "service command wait must complete the turn: {events:?}"
    );
    assert!(
        failure_code(&events).is_none(),
        "service command wait must not fail the turn: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "service command done"
        )),
        "service command completion text must arrive: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::WaitStarted { .. })),
        "a service command must not start a background wait: {events:?}"
    );
}

#[tokio::test]
async fn antigravity_subagent_wait_suspends_the_watchdog() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("subagent-wait.log");
    let adapter = watchdog_adapter();
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env
        .push(("FAKE_AGY_SUBAGENT_WAIT_MS".to_owned(), "450".to_owned()));

    let (_handle, events) = run_turn(&adapter, ctx, None).await;

    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "subagent wait must complete the turn: {events:?}"
    );
    assert!(
        failure_code(&events).is_none(),
        "subagent wait must not fail the turn: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. }
                if text == "subagent finished" || text == "done"
        )),
        "subagent wake text must arrive: {events:?}"
    );

    let (wait_id, kind, summary, references, deadline_at) =
        wait_started(&events).unwrap_or_else(|| panic!("wait must start: {events:?}"));
    assert_eq!(kind, TurnWaitKind::AwaitedSubagent);
    assert_eq!(summary, "Waiting for subagent");
    assert_eq!(references, ["invoke_subagent".to_owned()]);
    assert!(deadline_at > 0);
    let (ended_id, outcome) =
        wait_ended(&events).unwrap_or_else(|| panic!("wait must end: {events:?}"));
    assert_eq!(ended_id, wait_id);
    assert_eq!(outcome, WaitOutcome::Woke);
}

#[tokio::test]
async fn antigravity_command_wait_then_subagent_launch_switches_wait_kind() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("command-then-subagent.log");
    let adapter = watchdog_adapter();
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env.push((
        "FAKE_AGY_COMMAND_THEN_SUBAGENT_WAIT_MS".to_owned(),
        "450".to_owned(),
    ));

    let (_handle, events) = run_turn(&adapter, ctx, None).await;

    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "command-then-subagent wait must complete the turn: {events:?}"
    );
    assert!(
        failure_code(&events).is_none(),
        "command-then-subagent wait must not fail the turn: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "subagent finished"
        )),
        "the subagent wake text must arrive: {events:?}"
    );

    let (wait_id, kind, ..) =
        wait_started(&events).unwrap_or_else(|| panic!("wait must start: {events:?}"));
    assert_eq!(kind, TurnWaitKind::BackgroundCommand);
    let updates = wait_updates(&events);
    assert!(
        updates.iter().any(|(kind, _, references)| {
            *kind == TurnWaitKind::AwaitedSubagent
                && references
                    .iter()
                    .any(|reference| reference == "invoke_subagent")
        }),
        "the completed subagent launch must update the wait kind: {events:?}"
    );
    let (ended_id, outcome) =
        wait_ended(&events).unwrap_or_else(|| panic!("wait must end: {events:?}"));
    assert_eq!(ended_id, wait_id);
    assert_eq!(outcome, WaitOutcome::Woke);
}

#[tokio::test]
async fn antigravity_background_wait_exceeding_deadline_fails_with_background_wait_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("background-deadline.log");
    let adapter = watchdog_adapter().with_background_wait_timeout(Duration::from_millis(120));
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env.push((
        "FAKE_AGY_BACKGROUND_COMMAND_WAIT_MS".to_owned(),
        "450".to_owned(),
    ));

    let (_handle, events) = run_turn(&adapter, ctx, None).await;

    assert_eq!(
        failure_code(&events),
        Some("background_wait_timeout"),
        "an expired background wait must fail with its own code: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "the expired wait must not complete the turn: {events:?}"
    );
    let (wait_id, kind, ..) =
        wait_started(&events).unwrap_or_else(|| panic!("wait must start: {events:?}"));
    assert_eq!(kind, TurnWaitKind::BackgroundCommand);
    assert_eq!(
        wait_id, "turn-agy:wait:1",
        "the started wait must be the one that expired: {events:?}"
    );
    let started_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::WaitStarted { .. }))
        .expect("wait started");
    let failed_index = events
        .iter()
        .position(|event| matches!(event, NormalizedAgentEvent::TurnFailed { .. }))
        .expect("failure present");
    assert!(started_index < failed_index);
}

#[tokio::test]
async fn antigravity_watchdog_resumes_after_subagent_wake_step() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("subagent-wake-stall.log");
    let adapter = watchdog_adapter();
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env
        .push(("FAKE_AGY_SUBAGENT_WAIT_MS".to_owned(), "40".to_owned()));
    ctx.env.push((
        "FAKE_AGY_SUBAGENT_WAKE_STALL_MS".to_owned(),
        "600".to_owned(),
    ));

    let (_handle, events) = run_turn(&adapter, ctx, None).await;

    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "subagent finished"
        )),
        "the wake step must arrive before the timeout: {events:?}"
    );
    assert_eq!(
        failure_code(&events),
        Some("streaming_timeout"),
        "post-wake silence must time out: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "the stalled turn must not complete: {events:?}"
    );
}

#[tokio::test]
async fn antigravity_plain_silence_times_out_without_background_work() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("plain-stall.log");
    let adapter = watchdog_adapter();
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.env
        .push(("FAKE_AGY_STALL_MS".to_owned(), "450".to_owned()));

    let (_handle, events) = run_turn(&adapter, ctx, None).await;

    assert_eq!(
        failure_code(&events),
        Some("streaming_timeout"),
        "plain silence must time out: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "the stalled turn must not complete: {events:?}"
    );
}

#[tokio::test]
async fn antigravity_rejects_unavailable_model_or_effort_instead_of_silent_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let adapter = fake_adapter(Vec::new());

    let log = dir.path().join("bad-model.log");
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.model = "not-an-offered-model".to_owned();
    let (tx, _rx) = mpsc::channel(8);
    let error = adapter
        .start_turn(ctx, tx)
        .await
        .expect_err("unavailable model must fail start_turn");
    assert!(
        matches!(error, AdapterError::Unsupported(_)),
        "expected Unsupported for unavailable model, got {error:?}"
    );

    let log = dir.path().join("bad-effort.log");
    let mut ctx = make_ctx(dir.path(), &log);
    ctx.reasoning_effort = Some("impossible".to_owned());
    let (tx, _rx) = mpsc::channel(8);
    let error = adapter
        .start_turn(ctx, tx)
        .await
        .expect_err("unavailable effort must fail start_turn");
    assert!(
        matches!(error, AdapterError::Unsupported(_)),
        "expected Unsupported for unavailable effort, got {error:?}"
    );
}
