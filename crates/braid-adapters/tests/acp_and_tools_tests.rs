//! Behavior tests for the generic ACP v1 stdio adapter against a deterministic fake agent.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use braid_adapters::acp::AcpAdapter;
use braid_adapters::acp::browser_mcp::{
    self, BrowserMcpAccess, BrowserMcpBinding, BrowserMcpProvider,
};
use braid_core::config::AcpAgentConfig;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, TurnContext, TurnHandle,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, InteractionMode, PermissionMode, ToolCallStatus, UserMessage,
};
use braid_protocol::http::{AgentExtensionKind, AgentExtensionSource};
use serde_json::{Value, json};
use tokio::sync::mpsc;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_acp_agent.mjs")
}

fn ctx(dir: &Path, log: &Path) -> TurnContext {
    TurnContext {
        thread_id: "thread-test".to_owned(),
        turn_id: "turn-test".to_owned(),
        provider_session_id: None,
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "acp-fake".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.to_path_buf(),
        env: vec![(
            "FAKE_ACP_LOG".to_owned(),
            log.to_string_lossy().into_owned(),
        )],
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

fn adapter() -> AcpAdapter {
    adapter_with_args(&[])
}

fn adapter_with_args(extra: &[&str]) -> AcpAdapter {
    let mut args = vec![fixture().to_string_lossy().into_owned()];
    args.extend(extra.iter().map(|arg| (*arg).to_owned()));
    AcpAdapter::new(
        "acp-fake",
        AcpAgentConfig {
            agent_id: "fake-acp".to_owned(),
            command: "node".to_owned(),
            args,
        },
    )
}

/// Writes a temporary copy of the fake agent that also reports one successful and one failed
/// `compaction_update`. The checked-in fixture stays untouched.
fn compaction_fixture(dir: &Path) -> PathBuf {
    let source = std::fs::read_to_string(fixture()).expect("read fake acp agent");
    let anchor = r#"    update({
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "hello from acp" },
    });"#;
    assert!(source.contains(anchor), "fixture chunk anchor changed");
    let patched = source.replace(
        anchor,
        &format!(
            "{anchor}\n    update({{\n      sessionUpdate: \"compaction_update\",\n      \
             compactionId: \"cmp-1\",\n      status: \"completed\",\n    }});\n    \
             update({{\n      sessionUpdate: \"compaction_update\",\n      compactionId: \
             \"cmp-2\",\n      status: \"failed\",\n      error: \"summary model unavailable\",\n    }});"
        ),
    );
    let path = dir.join("fake_acp_compaction.mjs");
    std::fs::write(&path, patched).expect("write compaction fixture");
    path
}

/// Writes a temporary copy of the fake agent that reports one provider title, one empty title and
/// one title-less `session_info_update`. The checked-in fixture stays untouched.
fn title_fixture(dir: &Path) -> PathBuf {
    let source = std::fs::read_to_string(fixture()).expect("read fake acp agent");
    let anchor = r#"    update({
      sessionUpdate: "agent_message_chunk",
      content: { type: "text", text: "hello from acp" },
    });"#;
    assert!(source.contains(anchor), "fixture chunk anchor changed");
    let patched = source.replace(
        anchor,
        &format!(
            "{anchor}\n    update({{\n      sessionUpdate: \"session_info_update\",\n      \
             title: \"ACP session title\",\n    }});\n    \
             update({{ sessionUpdate: \"session_info_update\", title: \"\" }});\n    \
             update({{ sessionUpdate: \"session_info_update\" }});"
        ),
    );
    let path = dir.join("fake_acp_title.mjs");
    std::fs::write(&path, patched).expect("write title fixture");
    path
}

/// Writes a temporary copy of the fake agent that reports an `available_commands_update` before
/// the `session/new` response resolves, and optionally clears it during the prompt.
fn available_commands_fixture(dir: &Path, clear_during_prompt: bool) -> PathBuf {
    let source = std::fs::read_to_string(fixture()).expect("read fake acp agent");
    let anchor = r#"    activeSession = SESSION;
    reply(msg.id, { sessionId: activeSession });"#;
    assert!(
        source.contains(anchor),
        "fixture session/new anchor changed"
    );
    let mut patched = source.replace(
        anchor,
        &format!(
            "    activeSession = SESSION;\n    update({{\n      sessionUpdate: \
             \"available_commands_update\",\n      availableCommands: [\n        {{ name: \
             \"create_plan\", description: \"Create a plan.\" }},\n        {{ name: \
             \"/research_codebase\", description: \"Research the codebase.\" }},\n        {{ \
             name: \"create_plan\", description: \"Duplicate ignored.\" }},\n        {{ name: \
             \"\", description: \"Empty ignored.\" }},\n      ],\n    }});\n{anchor}"
        ),
    );
    if clear_during_prompt {
        let prompt_anchor = r#"    promptId = msg.id;
    log({ prompt_blocks: msg.params?.prompt ?? [] });"#;
        assert!(
            patched.contains(prompt_anchor),
            "fixture session/prompt anchor changed"
        );
        patched = patched.replace(
            prompt_anchor,
            &format!(
                "{prompt_anchor}\n    update({{ sessionUpdate: \"available_commands_update\", \
                 availableCommands: [] }});"
            ),
        );
    }
    let name = if clear_during_prompt {
        "fake_acp_commands_clear.mjs"
    } else {
        "fake_acp_commands.mjs"
    };
    let path = dir.join(name);
    std::fs::write(&path, patched).expect("write commands fixture");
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

fn approved() -> ApprovalDecision {
    ApprovalDecision {
        outcome: braid_protocol::domain::ApprovalOutcome::Approved,
        ..Default::default()
    }
}

fn denied() -> ApprovalDecision {
    ApprovalDecision {
        outcome: braid_protocol::domain::ApprovalOutcome::Denied,
        ..Default::default()
    }
}

fn selected_option(path: &Path) -> String {
    log_lines(path)
        .into_iter()
        .find_map(|entry| {
            entry
                .get("selected_option")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .expect("fake should log the selected permission option")
}

async fn turn_with(
    acp: &AcpAdapter,
    ctx: TurnContext,
    decision: Option<ApprovalDecision>,
) -> (TurnHandle, Vec<NormalizedAgentEvent>) {
    let (tx, mut rx) = mpsc::channel(64);
    let handle = acp.start_turn(ctx, tx).await.expect("start acp turn");
    let mut events = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = rx.recv().await {
            if let NormalizedAgentEvent::ApprovalRequested { request_id, .. } = &event
                && let Some(decision) = &decision
            {
                acp.respond_approval(&handle, request_id, decision.clone())
                    .await
                    .expect("respond to acp approval");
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
    .expect("turn should reach a terminal event before timeout");
    (handle, events)
}

#[tokio::test]
async fn acp_answers_unknown_and_elicitation_requests_instead_of_hanging() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("probe.log");
    let acp = adapter();
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_PROBE_REQUESTS".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&acp, turn_ctx, Some(approved())).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "the turn must still complete: {events:?}"
    );

    let probes: Vec<Value> = log_lines(&log)
        .into_iter()
        .filter_map(|entry| entry.get("probe_response").cloned())
        .collect();
    let unknown = probes
        .iter()
        .find(|entry| entry.get("id") == Some(&json!(9001)))
        .expect("the unknown request must be answered");
    assert_eq!(
        unknown.pointer("/error/code"),
        Some(&json!(-32601)),
        "an unimplemented request gets a method-not-found reply: {unknown}"
    );
    let elicitation = probes
        .iter()
        .find(|entry| entry.get("id") == Some(&json!(9002)))
        .expect("the elicitation request must be answered");
    assert_eq!(
        elicitation.pointer("/result/action"),
        Some(&json!("decline")),
        "an unsupported elicitation is declined instead of ignored: {elicitation}"
    );
}

#[tokio::test]
async fn acp_streams_text_reasoning_tools_and_permission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("stream.log");
    let acp = adapter();
    assert_eq!(acp.provider_id(), "acp-fake");
    let (_handle, events) = turn_with(&acp, ctx(dir.path(), &log), Some(approved())).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some(id)
            } if id.as_str() == "acp-session-1"
        )),
        "TurnStarted with the created session is missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text.as_str() == "hello from acp"
        )),
        "streamed text chunk is missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ReasoningDelta { text, .. } if text.as_str() == "thinking"
        )),
        "streamed reasoning chunk is missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolStarted {
                tool_call_id,
                name,
                ..
            } if tool_call_id.as_str() == "tool-1" && name.as_str() == "bash"
        )),
        "tool start is missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                status,
                ..
            } if tool_call_id.as_str() == "tool-1" && matches!(status, braid_protocol::domain::ToolCallStatus::Completed)
        )),
        "tool completion is missing: {events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ApprovalRequested { kind, .. }
                if matches!(kind, ApprovalKind::ToolApproval)
        )),
        "tool approval request is missing: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete: {events:?}"
    );
    assert_eq!(selected_option(&log), "allow_once");
}

#[tokio::test]
async fn compaction_update_frames_normalize_to_shared_compaction_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("compaction.log");
    let script = compaction_fixture(dir.path());
    let acp = AcpAdapter::new(
        "acp-fake",
        AcpAgentConfig {
            agent_id: "fake-acp".to_owned(),
            command: "node".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
        },
    );
    let (_handle, events) = turn_with(&acp, ctx(dir.path(), &log), Some(approved())).await;
    let compactions: Vec<Value> = events
        .iter()
        .filter_map(|event| {
            let value = serde_json::to_value(event).ok()?;
            (value["type"] == json!("context_compacted")).then_some(value)
        })
        .collect();
    assert_eq!(
        compactions.len(),
        2,
        "each ACP compaction_update must normalize: {events:?}"
    );
    assert_eq!(compactions[0]["failed"], json!(false));
    assert!(compactions[0]["reason"].is_null(), "{}", compactions[0]);
    assert_eq!(compactions[1]["failed"], json!(true));
    assert_eq!(
        compactions[1]["reason"],
        json!("summary model unavailable"),
        "a failed ACP compaction keeps its error text"
    );
}

#[tokio::test]
async fn session_info_update_title_normalizes_to_title_suggested() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("title.log");
    let script = title_fixture(dir.path());
    let acp = AcpAdapter::new(
        "acp-fake",
        AcpAgentConfig {
            agent_id: "fake-acp".to_owned(),
            command: "node".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
        },
    );
    let (_handle, events) = turn_with(&acp, ctx(dir.path(), &log), Some(approved())).await;
    let titles: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            NormalizedAgentEvent::TitleSuggested { title } => Some(title.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        titles,
        vec!["ACP session title".to_owned()],
        "only the non-empty ACP title must normalize: {events:?}"
    );
}

#[tokio::test]
async fn acp_denies_permission_with_reject_option() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("deny.log");
    let acp = adapter();
    let (_handle, events) = turn_with(&acp, ctx(dir.path(), &log), Some(denied())).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "denied turn should still reach a terminal completion: {events:?}"
    );
    assert_eq!(selected_option(&log), "reject_once");
}

#[tokio::test]
async fn acp_advertises_only_supervised_and_full_access_permission_modes() {
    let capabilities = adapter().capabilities();
    assert_eq!(
        capabilities.permission_modes,
        vec![PermissionMode::Supervised, PermissionMode::FullAccess]
    );
    assert!(capabilities.supports_agent_extensions);
}

#[tokio::test]
async fn acp_captures_available_commands_during_handshake() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("commands.log");
    let script = available_commands_fixture(dir.path(), false);
    let acp = AcpAdapter::new(
        "acp-fake",
        AcpAgentConfig {
            agent_id: "fake-acp".to_owned(),
            command: "node".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
        },
    );
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&acp, turn_ctx, None).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn must complete: {events:?}"
    );

    let entries = acp.agent_extensions();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_eq!(entries[0].kind, AgentExtensionKind::Command);
    assert_eq!(entries[0].name, "create_plan");
    assert_eq!(entries[0].description, "Create a plan.");
    assert_eq!(entries[0].source, AgentExtensionSource::Unknown);
    assert_eq!(entries[0].invocation, "/create_plan");
    assert_eq!(entries[1].kind, AgentExtensionKind::Command);
    assert_eq!(entries[1].name, "research_codebase");
    assert_eq!(entries[1].description, "Research the codebase.");
    assert_eq!(entries[1].source, AgentExtensionSource::Unknown);
    assert_eq!(entries[1].invocation, "/research_codebase");
}

#[tokio::test]
async fn acp_empty_available_commands_update_clears_the_cache() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("commands-clear.log");
    let script = available_commands_fixture(dir.path(), true);
    let acp = AcpAdapter::new(
        "acp-fake",
        AcpAgentConfig {
            agent_id: "fake-acp".to_owned(),
            command: "node".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
        },
    );
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&acp, turn_ctx, None).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn must complete: {events:?}"
    );
    assert!(
        acp.agent_extensions().is_empty(),
        "empty available_commands_update must clear commands"
    );
}

#[tokio::test]
async fn acp_full_access_auto_allows_permission_without_user_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("full-auto.log");
    let acp = adapter();
    let mut turn = ctx(dir.path(), &log);
    turn.permission_mode = PermissionMode::FullAccess;
    let (_handle, events) = turn_with(&acp, turn, None).await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })),
        "full-access ACP turn must not emit ApprovalRequested: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "full-access turn should still complete: {events:?}"
    );
    assert_eq!(selected_option(&log), "allow_once");
}

#[tokio::test]
async fn acp_supervised_turn_still_requests_approval() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("supervised.log");
    let acp = adapter();
    let mut turn = ctx(dir.path(), &log);
    turn.permission_mode = PermissionMode::Supervised;
    let (_handle, events) = turn_with(&acp, turn, Some(approved())).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::ApprovalRequested { .. })),
        "supervised ACP turn must emit ApprovalRequested: {events:?}"
    );
    assert_eq!(selected_option(&log), "allow_once");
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
async fn acp_cancel_reaps_the_process_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("cancel.log");
    let child_pid_file = dir.path().join("child.pid");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_HOLD".to_owned(), "1".to_owned()));
    turn_ctx.env.push((
        "FAKE_ACP_CHILD_PID_FILE".to_owned(),
        child_pid_file.to_string_lossy().into_owned(),
    ));

    let acp = adapter();
    let (tx, mut rx) = mpsc::channel(64);
    let handle = acp
        .start_turn(turn_ctx, tx)
        .await
        .expect("start held acp turn");

    let agent_pid = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if log.exists()
                && let Some(pid) = log_lines(&log)
                    .into_iter()
                    .find_map(|entry| entry.get("pid").and_then(Value::as_u64))
            {
                return pid.to_string();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("fake should log its pid");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if child_pid_file.exists()
                && log_lines(&log)
                    .iter()
                    .any(|entry| entry.get("child_pid").is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("fake should spawn and log its child");
    let child_pid = std::fs::read_to_string(&child_pid_file)
        .expect("child pid file")
        .trim()
        .to_owned();
    assert!(process_alive(&agent_pid), "fake agent should be alive");
    assert!(process_alive(&child_pid), "child should be alive");

    acp.cancel(&handle).await.expect("cancel acp turn");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let cancelled = log_lines(&log)
                .iter()
                .any(|entry| entry.get("cancelled").and_then(Value::as_bool) == Some(true));
            if cancelled || !process_alive(&agent_pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("fake should log cancellation or exit");

    tokio::time::timeout(Duration::from_secs(5), async {
        while process_alive(&child_pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the whole child process tree should be reaped within 5s");

    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(event, NormalizedAgentEvent::TurnCompleted { .. }),
            "turn completed after cancel: {event:?}"
        );
    }
}

#[tokio::test]
async fn acp_uses_no_cursor_extensions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("methods.log");
    let acp = adapter();
    let (_handle, events) = turn_with(&acp, ctx(dir.path(), &log), Some(approved())).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete: {events:?}"
    );
    let methods: Vec<String> = log_lines(&log)
        .iter()
        .filter_map(|entry| {
            entry
                .get("method")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert!(
        !methods.is_empty(),
        "fake should have logged methods: {methods:?}"
    );
    assert!(
        methods.iter().all(|method| !method.starts_with("cursor/")),
        "cursor extension methods were invoked: {methods:?}"
    );
}

// Behavior tests for the SHA-256 verified ACP registry tool installer.
mod tool_installer {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::{Router, routing::get};
    use braid_adapters::tools::{
        InstalledTool, install_from_file, install_from_manifest, list, remove,
    };
    use sha2::{Digest, Sha256};
    use tokio::task::JoinHandle;

    const PAYLOAD: &[u8] = b"verified tool payload\n";

    fn digest(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn tar_gz(entry: &str, bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut builder = tar::Builder::new(&mut encoder);
            let mut header = tar::Header::new_gnu();
            header.as_gnu_mut().expect("gnu header").name[..entry.len()]
                .copy_from_slice(entry.as_bytes());
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_cksum();
            builder.append(&header, bytes).expect("append tar entry");
            builder.finish().expect("finish tar archive");
        }
        encoder.finish().expect("finish gzip stream")
    }

    fn tar_gz_absolute(entry: &Path, bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut builder = tar::Builder::new(&mut encoder);
            let mut header = tar::Header::new_gnu();
            header.set_path_absolute(entry).expect("absolute tar entry");
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_cksum();
            builder
                .append(&header, bytes)
                .expect("append absolute entry");
            builder.finish().expect("finish tar archive");
        }
        encoder.finish().expect("finish gzip stream")
    }

    #[cfg(unix)]
    fn tar_gz_symlink(name: &str, target: &str) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut builder = tar::Builder::new(&mut encoder);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_path(name).expect("symlink entry path");
            header.set_link_name(target).expect("symlink target");
            header.set_size(0);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append(&header, &[][..])
                .expect("append symlink entry");
            builder.finish().expect("finish tar archive");
        }
        encoder.finish().expect("finish gzip stream")
    }

    fn zip(entry: &str, bytes: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        archive.start_file(entry, options).expect("start zip entry");
        archive.write_all(bytes).expect("write zip entry");
        archive.finish().expect("finish zip archive").into_inner()
    }

    fn zip_deflated(entry: &str, bytes: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        archive.start_file(entry, options).expect("start zip entry");
        archive.write_all(bytes).expect("write zip entry");
        archive.finish().expect("finish zip archive").into_inner()
    }

    #[cfg(unix)]
    fn tar_gz_with_mode(entry: &str, bytes: &[u8], mode: u32) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut builder = tar::Builder::new(&mut encoder);
            let mut header = tar::Header::new_gnu();
            header.as_gnu_mut().expect("gnu header").name[..entry.len()]
                .copy_from_slice(entry.as_bytes());
            header.set_size(bytes.len() as u64);
            header.set_mode(mode);
            header.set_entry_type(tar::EntryType::Regular);
            header.set_cksum();
            builder.append(&header, bytes).expect("append tar entry");
            builder.finish().expect("finish tar archive");
        }
        encoder.finish().expect("finish gzip stream")
    }

    fn tar_gz_empty_entries(count: usize) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        {
            let mut builder = tar::Builder::new(&mut encoder);
            for index in 0..count {
                let name = format!("entry-{index}.txt");
                let mut header = tar::Header::new_gnu();
                header.as_gnu_mut().expect("gnu header").name[..name.len()]
                    .copy_from_slice(name.as_bytes());
                header.set_size(0);
                header.set_mode(0o644);
                header.set_entry_type(tar::EntryType::Regular);
                header.set_cksum();
                builder
                    .append(&header, &[][..])
                    .expect("append empty entry");
            }
            builder.finish().expect("finish tar archive");
        }
        encoder.finish().expect("finish gzip stream")
    }

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write fixture");
        path
    }

    fn manifest(id: &str, version: &str, url: &str, sha256: &str) -> String {
        serde_json::json!({
            "tools": [{
                "id": id,
                "version": version,
                "url": url,
                "sha256": sha256,
            }]
        })
        .to_string()
    }

    fn tools_dir(root: &Path) -> PathBuf {
        let path = root.join("tools");
        std::fs::create_dir_all(&path).expect("create tools dir");
        path
    }

    struct FixtureServer {
        url: String,
        manifest: Arc<Mutex<String>>,
        task: JoinHandle<()>,
    }

    impl Drop for FixtureServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl FixtureServer {
        fn set_manifest(&self, body: String) {
            *self.manifest.lock().expect("manifest lock") = body;
        }
    }

    async fn start_fixture(archive: Vec<u8>) -> FixtureServer {
        let manifest: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let manifest_route = Arc::clone(&manifest);
        let archive = Arc::new(archive);
        let archive_route = Arc::clone(&archive);
        let app = Router::new()
            .route(
                "/manifest.json",
                get(move || {
                    let body = manifest_route.lock().expect("manifest lock").clone();
                    async move { body }
                }),
            )
            .route(
                "/archive.tar.gz",
                get(move || {
                    let body = archive_route.as_ref().clone();
                    async move { body }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback fixture server");
        let address = listener.local_addr().expect("fixture server address");
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("fixture server should serve");
        });
        FixtureServer {
            url: format!("http://{address}"),
            manifest,
            task,
        }
    }

    async fn wait_ready(url: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if reqwest::get(format!("{url}/manifest.json")).await.is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("fixture server should accept connections within 5s");
    }

    #[tokio::test]
    async fn http_manifest_install_is_atomic_and_listed() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = tar_gz("safe.txt", PAYLOAD);
        let sha256 = digest(&archive);
        let fixture = start_fixture(archive).await;
        fixture.set_manifest(manifest(
            "fake-tool",
            "1.0.0",
            &format!("{}/archive.tar.gz", fixture.url),
            &sha256,
        ));
        wait_ready(&fixture.url).await;

        let installed = install_from_manifest(
            &format!("{}/manifest.json", fixture.url),
            "fake-tool",
            &target,
        )
        .await
        .unwrap_or_else(|_| panic!("http manifest install should succeed"));
        assert_eq!(installed.id, "fake-tool");
        assert_eq!(installed.version, "1.0.0");
        assert_eq!(installed.path, target.join("fake-tool"));
        assert_eq!(
            std::fs::read(target.join("fake-tool").join("safe.txt")).expect("installed file"),
            PAYLOAD
        );

        let entries: Vec<String> = std::fs::read_dir(&target)
            .expect("read tools dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, vec!["fake-tool".to_owned()], "staging residue");

        let listed = list(&target).unwrap_or_else(|_| panic!("list should succeed"));
        assert!(
            listed.iter().any(|tool: &InstalledTool| {
                tool.id == "fake-tool"
                    && tool.version == "1.0.0"
                    && tool.path == target.join("fake-tool")
            }),
            "installed tool missing from list"
        );
    }

    #[tokio::test]
    async fn local_archive_install_and_remove() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = zip("local.txt", PAYLOAD);
        let sha256 = digest(&archive);
        let file = write_file(root.path(), "fake-tool.zip", &archive);
        let installed = install_from_file(&file, &sha256, "fake-tool-zip", &target)
            .await
            .unwrap_or_else(|_| panic!("local archive install should succeed"));
        assert_eq!(installed.id, "fake-tool-zip");
        assert_eq!(installed.path, target.join("fake-tool-zip"));
        assert_eq!(
            std::fs::read(target.join("fake-tool-zip").join("local.txt")).expect("installed file"),
            PAYLOAD
        );
        assert!(
            list(&target)
                .unwrap_or_else(|_| panic!("list should succeed"))
                .iter()
                .any(|tool| tool.id == "fake-tool-zip"),
            "installed tool missing from list"
        );
        remove(&target, "fake-tool-zip").unwrap_or_else(|_| panic!("remove should succeed"));
        assert!(
            !target.join("fake-tool-zip").exists(),
            "removed directory should be gone"
        );
        assert!(
            list(&target)
                .unwrap_or_else(|_| panic!("list after remove should succeed"))
                .iter()
                .all(|tool| tool.id != "fake-tool-zip"),
            "removed tool still listed"
        );
    }

    #[tokio::test]
    async fn file_manifest_install_from_file_url() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = zip("local.txt", PAYLOAD);
        let sha256 = digest(&archive);
        let archive_path = write_file(root.path(), "file-tool.zip", &archive);
        let manifest_path = write_file(
            root.path(),
            "manifest.json",
            manifest(
                "file-tool",
                "2.0.0",
                &format!("file://{}", archive_path.display()),
                &sha256,
            )
            .as_bytes(),
        );
        let installed = install_from_manifest(
            &format!("file://{}", manifest_path.display()),
            "file-tool",
            &target,
        )
        .await
        .unwrap_or_else(|_| panic!("file manifest install should succeed"));
        assert_eq!(installed.id, "file-tool");
        assert_eq!(installed.version, "2.0.0");
        assert_eq!(
            std::fs::read(target.join("file-tool").join("local.txt")).expect("installed file"),
            PAYLOAD
        );
    }

    #[tokio::test]
    async fn malformed_and_mismatched_digests_leave_no_residue() {
        let archive = zip("local.txt", PAYLOAD);
        let valid = digest(&archive);
        let cases = [
            ("uppercase", format!("A{}", &valid[1..])),
            ("short", valid[..63].to_owned()),
            ("non_hex", format!("{}z", "0".repeat(63))),
            ("mismatched", digest(b"other payload")),
        ];
        for (case, sha256) in cases {
            let root = tempfile::tempdir().expect("tempdir");
            let target = tools_dir(root.path());
            let file = write_file(root.path(), "reject.zip", &archive);
            let id = format!("reject-{case}");
            assert!(
                install_from_file(&file, &sha256, &id, &target)
                    .await
                    .is_err(),
                "{case} digest should be rejected"
            );
            assert!(
                !target.join(&id).exists(),
                "{case} digest left a destination directory"
            );
            assert!(
                list(&target)
                    .unwrap_or_else(|_| panic!("list should succeed"))
                    .is_empty(),
                "{case} digest left a listed tool"
            );
        }
    }

    #[tokio::test]
    async fn tar_traversal_entry_is_rejected() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = tar_gz("../escape.txt", PAYLOAD);
        let file = write_file(root.path(), "traversal.tar.gz", &archive);
        assert!(
            install_from_file(&file, &digest(&archive), "tar-traversal", &target)
                .await
                .is_err(),
            "tar traversal entry should be rejected"
        );
        assert!(
            !target.join("tar-traversal").exists(),
            "no destination directory should remain"
        );
        assert!(
            !target.join("escape.txt").exists(),
            "no escape file should appear"
        );
    }

    #[tokio::test]
    async fn tar_absolute_entry_is_rejected() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let absolute = root.path().join("absolute-escape.txt");
        let archive = tar_gz_absolute(&absolute, PAYLOAD);
        let file = write_file(root.path(), "absolute.tar.gz", &archive);
        assert!(
            install_from_file(&file, &digest(&archive), "tar-absolute", &target)
                .await
                .is_err(),
            "absolute tar entry should be rejected"
        );
        assert!(
            !target.join("tar-absolute").exists(),
            "no destination directory should remain"
        );
        assert!(!absolute.exists(), "no file at the absolute entry target");
    }

    #[tokio::test]
    async fn zip_traversal_entry_is_rejected() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = zip("../escape.txt", PAYLOAD);
        let file = write_file(root.path(), "traversal.zip", &archive);
        assert!(
            install_from_file(&file, &digest(&archive), "zip-traversal", &target)
                .await
                .is_err(),
            "zip traversal entry should be rejected"
        );
        assert!(
            !target.join("zip-traversal").exists(),
            "no destination directory should remain"
        );
        assert!(
            !target.join("escape.txt").exists(),
            "no escape file should appear"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn escaping_tar_symlink_is_rejected() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = tar_gz_symlink("escape-link", "../outside-target");
        let file = write_file(root.path(), "symlink.tar.gz", &archive);
        assert!(
            install_from_file(&file, &digest(&archive), "tar-symlink", &target)
                .await
                .is_err(),
            "escaping tar symlink should be rejected"
        );
        assert!(
            !target.join("tar-symlink").exists(),
            "no destination directory should remain"
        );
        assert!(
            !target.join("outside-target").exists(),
            "no escape target should appear"
        );
    }

    #[tokio::test]
    async fn compression_bomb_archives_are_rejected() {
        let zeros = vec![0u8; 1024 * 1024];
        for (label, archive) in [
            ("bomb-tar", tar_gz("bomb.txt", &zeros)),
            ("bomb-zip", zip_deflated("bomb.txt", &zeros)),
        ] {
            let root = tempfile::tempdir().expect("tempdir");
            let target = tools_dir(root.path());
            let file = write_file(root.path(), "bomb.bin", &archive);
            let result = install_from_file(&file, &digest(&archive), label, &target).await;
            assert!(result.is_err(), "{label} must be rejected as a zip bomb");
            assert!(
                !target.join(label).exists(),
                "{label} left a destination directory"
            );
            assert!(
                list(&target)
                    .unwrap_or_else(|_| panic!("list should succeed"))
                    .is_empty(),
                "{label} left a listed tool"
            );
        }
    }

    #[tokio::test]
    async fn archives_with_too_many_entries_are_rejected() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = tar_gz_empty_entries(10_001);
        let file = write_file(root.path(), "many.tar.gz", &archive);
        let result = install_from_file(&file, &digest(&archive), "too-many", &target).await;
        assert!(result.is_err(), "entry count limit must be enforced");
        assert!(!target.join("too-many").exists());
    }

    #[tokio::test]
    async fn failed_replacement_keeps_previous_install_and_success_swaps_atomically() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = zip("keep.txt", PAYLOAD);
        let file = write_file(root.path(), "v1.zip", &archive);
        install_from_file(&file, &digest(&archive), "replace-tool", &target)
            .await
            .expect("initial install");

        let bad = zip("../escape.txt", PAYLOAD);
        let bad_file = write_file(root.path(), "bad.zip", &bad);
        assert!(
            install_from_file(&bad_file, &digest(&bad), "replace-tool", &target)
                .await
                .is_err(),
            "bad replacement must fail"
        );
        assert_eq!(
            std::fs::read(target.join("replace-tool").join("keep.txt"))
                .expect("previous tool intact"),
            PAYLOAD,
            "failed replacement must not lose the previous install"
        );
        assert!(
            list(&target)
                .unwrap_or_else(|_| panic!("list should succeed"))
                .iter()
                .any(|tool| tool.id == "replace-tool"),
            "previous tool must stay listed"
        );

        let next = zip("next.txt", b"new payload\n");
        let next_file = write_file(root.path(), "v2.zip", &next);
        let installed = install_from_file(&next_file, &digest(&next), "replace-tool", &target)
            .await
            .expect("replacement install should succeed");
        assert_eq!(installed.path, target.join("replace-tool"));
        assert_eq!(
            std::fs::read(target.join("replace-tool").join("next.txt")).expect("new tool file"),
            b"new payload\n"
        );
        assert!(
            !target.join("replace-tool").join("keep.txt").exists(),
            "old tool contents must be gone after swap"
        );
        let entries: Vec<String> = std::fs::read_dir(&target)
            .expect("read tools dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            entries,
            vec!["replace-tool".to_owned()],
            "backup or staging residue must not remain"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn extracted_permissions_are_masked_to_0755() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = tar_gz_with_mode("tool-bin", b"#!/bin/sh\n", 0o6777);
        let file = write_file(root.path(), "perm.tar.gz", &archive);
        install_from_file(&file, &digest(&archive), "perm-tool", &target)
            .await
            .expect("permission fixture should install");
        let mode = std::fs::metadata(target.join("perm-tool").join("tool-bin"))
            .expect("stat installed file")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, 0o755, "extracted modes must be masked to 0o755");
    }

    #[tokio::test]
    async fn oversized_manifest_response_is_rejected() {
        let root = tempfile::tempdir().expect("tempdir");
        let target = tools_dir(root.path());
        let archive = zip("safe.txt", PAYLOAD);
        let fixture = start_fixture(archive).await;
        wait_ready(&fixture.url).await;
        fixture.set_manifest("x".repeat(1024 * 1024 + 1));
        let result = install_from_manifest(
            &format!("{}/manifest.json", fixture.url),
            "oversized",
            &target,
        )
        .await;
        assert!(
            result.is_err(),
            "a manifest above the response cap must be rejected"
        );
        assert!(!target.join("oversized").exists());
    }
}

// AC-003: ACP tool calls normalize into the shared vocabulary with category evidence.
#[tokio::test]
async fn tool_calls_emit_shared_vocabulary_and_typed_evidence() {
    let dir = tempfile::tempdir().expect("temp dir");
    let log = dir.path().join("acp-tools.log");
    let script = dir.path().join("fake-acp-tools.mjs");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env node
import { createInterface } from "node:readline";
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
function send(frame) { process.stdout.write(JSON.stringify(frame) + "\n"); }
function notify(method, params) { send({ jsonrpc:"2.0", method, params }); }
function reply(id, result) { send({ jsonrpc:"2.0", id, result }); }
rl.on("line", (line) => {
  const msg = JSON.parse(line);
  if (msg.method === "initialize") return reply(msg.id, { protocolVersion: 1, agentCapabilities: {} });
  if (msg.method === "session/new") return reply(msg.id, { sessionId: "s1" });
  if (msg.method !== "session/prompt") return;
  notify("session/update", { sessionId: "s1", update: { sessionUpdate: "agent_message_chunk", content: { type:"text", text:"" } } });
  const tools = [
    { toolCallId:"t1", title:"bash", rawInput:{ command:"cargo test" }, kind:"execute" },
    { toolCallId:"t2", title:"write_file", rawInput:{ path:"src/a.ts" }, kind:"edit" },
    { toolCallId:"t3", title:"read_file", rawInput:{ path:"src/a.ts" }, kind:"read" },
    { toolCallId:"t4", title:"grep", rawInput:{ pattern:"needle" }, kind:"search" },
    { toolCallId:"t5", title:"web_search", rawInput:{ query:"braid" }, kind:"search" },
    { toolCallId:"t6", title:"web_fetch", rawInput:{ url:"https://example.test/doc" }, kind:"fetch" },
    { toolCallId:"t7", title:"Skill", rawInput:{ skill:"planning", args:"build" }, kind:"other" },
    { toolCallId:"t8", title:"mystery_future_tool", rawInput:{}, kind:"other" },
  ];
  for (const t of tools) {
    notify("session/update", { sessionId:"s1", update: { sessionUpdate:"tool_call", ...t, status:"in_progress" } });
    notify("session/update", { sessionId:"s1", update: { sessionUpdate:"tool_call_update", toolCallId:t.toolCallId, status:"completed", rawOutput:{ output:"ok" } } });
  }
  reply(msg.id, { stopReason: "end_turn" });
});
"#,
    ).expect("write script");
    let ad = AcpAdapter::new(
        "acp-test",
        braid_core::config::AcpAgentConfig {
            agent_id: "acp-test".to_owned(),
            command: "node".to_owned(),
            args: vec![script.to_string_lossy().into_owned()],
        },
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel::<NormalizedAgentEvent>(128);
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx.provider_session_id = None;
    let _handle = ad.start_turn(turn_ctx, tx).await.expect("start");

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
        "bash",
        "write_file",
        "read_file",
        "grep",
        "web_search",
        "web_fetch",
        "Skill",
        "mystery_future_tool",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "missing {expected} in {names:?}"
        );
    }
}

// REQ-016 / AC-022 / AC-023: generic ACP reports no native child capability and a normal
// `session/update` stream never fabricates a subagent run, item or control.
#[tokio::test]
async fn ac023_acp_is_read_only_for_subagents_and_never_fabricates_child_items() {
    let capabilities = adapter().capabilities();
    assert!(
        !capabilities.supports_subagent_events,
        "ACP v1 carries no child-thread stream"
    );
    assert!(!capabilities.supports_subagent_steer);
    assert!(!capabilities.supports_subagent_cancel);
    assert!(!capabilities.supports_child_approval);
    assert!(!capabilities.supports_session_fork);

    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("subagent.log");
    let (handle, events) = turn_with(&adapter(), ctx(dir.path(), &log), Some(approved())).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::TextDelta { text, .. } if text == "hello from acp"
        )),
        "the ACP turn still streams its own text: {events:?}"
    );
    assert!(
        !events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::SubagentStarted { .. }
                | NormalizedAgentEvent::SubagentProgress { .. }
                | NormalizedAgentEvent::SubagentItem { .. }
                | NormalizedAgentEvent::SubagentCompleted { .. }
                | NormalizedAgentEvent::ChildApprovalRequested { .. }
        )),
        "a provider without native child events must not fabricate a child run: {events:?}"
    );
    let refused = handle;
    let steer = adapter()
        .steer_turn(
            &refused,
            braid_core::ports::SteerInput {
                text: "steer the child".to_owned(),
                attachments: Vec::new(),
                resolved_attachments: Vec::new(),
            },
        )
        .await;
    assert!(
        steer.is_err(),
        "an unsupported steer is refused instead of silently accepted: {steer:?}"
    );
}

#[tokio::test]
async fn acp_full_capabilities_selects_option_by_kind_emits_diff_exit_code_and_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("full.log");
    let acp = adapter();
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()));

    let (_handle, events) = turn_with(&acp, turn_ctx, Some(approved())).await;

    assert_eq!(
        selected_option(&log),
        "allow",
        "permission selection must match PermissionOptionKind instead of hardcoding allow_once"
    );
    let entries = log_lines(&log);
    let init = entries
        .iter()
        .find_map(|entry| entry.get("initialize_params"))
        .expect("initialize params logged");
    assert_eq!(init.pointer("/clientInfo/name"), Some(&json!("braid")));
    assert!(
        init.pointer("/clientCapabilities/session/configOptions")
            .is_some(),
        "initialize must declare session.configOptions capability: {init}"
    );
    assert!(
        init.pointer("/clientCapabilities/session/compaction")
            .is_some(),
        "initialize must declare session.compaction capability: {init}"
    );
    assert!(
        init.pointer("/hooks").is_none() && init.pointer("/clientCapabilities/hooks").is_none(),
        "ACP initialize must not advertise or configure provider hooks: {init}"
    );
    if let Some(session_params) = entries
        .iter()
        .find_map(|entry| entry.get("session/new_params"))
    {
        assert!(
            session_params.pointer("/hooks").is_none(),
            "ACP session creation must not configure provider hooks: {session_params}"
        );
    }
    let outcome = entries
        .iter()
        .find_map(|entry| entry.get("permission_outcome"))
        .expect("permission outcome logged");
    assert_eq!(
        outcome,
        &json!({ "outcome": "selected", "optionId": "allow" })
    );

    let completed_tool = events.iter().find_map(|event| match event {
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id,
            exit_code,
            metadata,
            ..
        } if tool_call_id == "tool-1" => Some((*exit_code, metadata.clone())),
        _ => None,
    });
    let (exit_code, metadata) = completed_tool.expect("tool-1 completed event");
    assert_eq!(exit_code, Some(0));
    let metadata = metadata.expect("diff metadata populated");
    assert_eq!(metadata.files.len(), 1);
    assert_eq!(metadata.files[0].path, "/tmp/demo.txt");
    assert_eq!(metadata.files[0].additions, Some(2));
    assert_eq!(metadata.files[0].deletions, Some(1));
    let diff = metadata.files[0].diff.as_deref().expect("rendered diff");
    assert!(diff.contains("-old line"), "diff missing deletion: {diff}");
    assert!(diff.contains("+new line"), "diff missing addition: {diff}");

    let usage = events.iter().find_map(|event| match event {
        NormalizedAgentEvent::TurnCompleted { usage } => usage.clone(),
        _ => None,
    });
    let usage = usage.expect("PromptResponse usage must be propagated");
    assert_eq!(usage.input_tokens, 120);
    assert_eq!(usage.output_tokens, 30);
    assert_eq!(usage.total_tokens, 150);
}

#[tokio::test]
async fn acp_resumes_existing_session_via_session_resume_when_advertised() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("resume.log");
    let acp = adapter();
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx.provider_session_id = Some("existing-acp-session".to_owned());
    turn_ctx
        .env
        .push(("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()));

    let (handle, events) = turn_with(&acp, turn_ctx, Some(approved())).await;
    assert_eq!(
        handle.provider_session_id.as_deref(),
        Some("existing-acp-session")
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "resumed turn should complete: {events:?}"
    );
    assert!(
        log_lines(&log).iter().any(|entry| {
            entry.get("resumed_session").and_then(Value::as_str) == Some("existing-acp-session")
        }),
        "agent should have received session/resume"
    );
}

#[tokio::test]
async fn acp_maps_auth_error_code_32000_to_auth_required() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("auth.log");
    let acp = adapter();
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_AUTH_ERROR".to_owned(), "1".to_owned()));

    let (tx, _rx) = mpsc::channel(16);
    let err = acp
        .start_turn(turn_ctx, tx)
        .await
        .expect_err("auth error must fail start_turn");
    assert!(
        matches!(err, braid_core::ports::AdapterError::AuthRequired(_)),
        "expected AuthRequired, got {err:?}"
    );
}

#[tokio::test]
async fn acp_encodes_image_and_file_attachments_in_prompt_blocks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("attachments.log");
    let img_path = dir.path().join("dot.png");
    let txt_path = dir.path().join("notes file.txt");
    std::fs::write(&img_path, b"PNGDATA").expect("write png");
    std::fs::write(&txt_path, b"hello notes").expect("write txt");

    let acp = adapter();
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()));
    turn_ctx.resolved_attachments = vec![
        braid_core::ports::ResolvedAttachment {
            attachment_id: "att-1".to_owned(),
            filename: "dot.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size_bytes: 7,
            sha256: "abc".to_owned(),
            path: img_path,
        },
        braid_core::ports::ResolvedAttachment {
            attachment_id: "att-2".to_owned(),
            filename: "notes file.txt".to_owned(),
            mime_type: "text/plain".to_owned(),
            size_bytes: 11,
            sha256: "def".to_owned(),
            path: txt_path,
        },
    ];

    let (_handle, events) = turn_with(&acp, turn_ctx, Some(approved())).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
    );

    let blocks = log_lines(&log)
        .into_iter()
        .find_map(|entry| {
            entry
                .get("prompt_blocks")
                .and_then(Value::as_array)
                .cloned()
        })
        .expect("prompt blocks logged");
    assert_eq!(
        blocks.len(),
        3,
        "expected image + resource_link + text: {blocks:?}"
    );
    assert_eq!(blocks[0]["type"], json!("image"));
    assert_eq!(blocks[0]["mimeType"], json!("image/png"));
    assert_eq!(blocks[0]["data"], json!("UE5HREFUQQ=="));
    assert_eq!(blocks[1]["type"], json!("resource_link"));
    assert_eq!(blocks[1]["mimeType"], json!("text/plain"));
    assert!(
        blocks[1]["uri"]
            .as_str()
            .is_some_and(|uri| uri.starts_with("file://") && uri.contains("notes%20file.txt")),
        "expected percent-encoded file URI: {:?}",
        blocks[1]
    );
    assert_eq!(blocks[2]["type"], json!("text"));
    assert_eq!(blocks[2]["text"], json!("hello"));
}

#[tokio::test]
async fn acp_appends_session_instructions_only_on_a_fresh_session() {
    for (index, (session, instructions, expected)) in [
        (None, None, None),
        (
            None,
            Some("Use the native steps tool."),
            Some("Use the native steps tool."),
        ),
        (
            Some("existing-acp-session"),
            Some("Use the native steps tool."),
            None,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join(format!("instructions-{index}.log"));
        let acp = adapter();
        let mut turn_ctx = ctx(dir.path(), &log);
        turn_ctx.provider_session_id = session.map(str::to_owned);
        turn_ctx.session_instructions = instructions.map(str::to_owned);
        if session.is_some() {
            turn_ctx
                .env
                .push(("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()));
        }
        let (_handle, events) = turn_with(&acp, turn_ctx, Some(approved())).await;
        assert!(
            events
                .iter()
                .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
        );
        let blocks = log_lines(&log)
            .into_iter()
            .find_map(|entry| {
                entry
                    .get("prompt_blocks")
                    .and_then(Value::as_array)
                    .cloned()
            })
            .expect("prompt blocks logged");
        assert_eq!(blocks.len(), if expected.is_some() { 2 } else { 1 });
        assert_eq!(blocks[0]["type"], json!("text"));
        assert_eq!(blocks[0]["text"], json!("hello"));
        if let Some(expected) = expected {
            assert_eq!(blocks[1]["type"], json!("text"));
            assert_eq!(blocks[1]["text"], json!(expected));
        }
    }
}

struct ScopedBrowserProvider;

impl BrowserMcpProvider for ScopedBrowserProvider {
    fn issue_access<'a>(
        &'a self,
        binding: &'a BrowserMcpBinding,
    ) -> Pin<Box<dyn Future<Output = Option<BrowserMcpAccess>> + Send + 'a>> {
        let granted = binding.thread_id.as_deref() == Some("thread-browser-test");
        Box::pin(async move {
            granted.then(|| BrowserMcpAccess {
                base_url: "http://127.0.0.1:7420".to_owned(),
                token: "scoped-token".to_owned(),
                actor: "acp-fake".to_owned(),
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

#[tokio::test]
async fn acp_new_and_resumed_turns_carry_browser_mcp_servers() {
    browser_mcp::install_provider(Arc::new(ScopedBrowserProvider));
    let dir = tempfile::tempdir().expect("tempdir");
    let new_log = dir.path().join("new.log");
    let resume_log = dir.path().join("resume.log");
    let acp = adapter();

    let mut first = ctx(dir.path(), &new_log);
    first.thread_id = "thread-browser-test".to_owned();
    first
        .env
        .push(("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()));
    first
        .env
        .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&acp, first, None).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "fresh turn should complete: {events:?}"
    );

    let mut second = ctx(dir.path(), &resume_log);
    second.thread_id = "thread-browser-test".to_owned();
    second.provider_session_id = Some("acp-session-1".to_owned());
    second
        .env
        .push(("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()));
    second
        .env
        .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&acp, second, None).await;
    browser_mcp::clear_provider();
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "resumed turn should complete: {events:?}"
    );

    for (path, key) in [
        (&new_log, "session/new_params"),
        (&resume_log, "session/resume_params"),
    ] {
        let params = log_lines(path)
            .into_iter()
            .find_map(|entry| entry.get(key).cloned())
            .unwrap_or_else(|| panic!("{key} not logged"));
        let servers = params["mcpServers"]
            .as_array()
            .unwrap_or_else(|| panic!("{key} lacks mcpServers: {params}"));
        assert!(
            servers
                .iter()
                .any(|server| server["name"].as_str() == Some("braid-browser")),
            "{key} must carry braid-browser: {params}"
        );
    }
}

#[tokio::test]
async fn acp_health_probe_learns_resume_and_fork_caps() {
    let plain = adapter();
    assert_eq!(
        plain.probe_health().await.status,
        braid_protocol::host::ProviderHealthStatus::Ready
    );
    let caps = plain.capabilities();
    assert!(!caps.supports_session_resume);
    assert!(!caps.supports_session_fork);

    let full = adapter_with_args(&["--full-caps"]);
    assert_eq!(
        full.probe_health().await.status,
        braid_protocol::host::ProviderHealthStatus::Ready
    );
    let caps = full.capabilities();
    assert!(caps.supports_session_resume);
    assert!(caps.supports_session_fork);
}

#[tokio::test]
async fn acp_rejects_resume_when_agent_did_not_advertise_resume_or_load() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("resume-unsupported.log");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx.provider_session_id = Some("existing-acp-session".to_owned());
    let (tx, _rx) = mpsc::channel(8);
    let error = adapter()
        .start_turn(turn_ctx, tx)
        .await
        .expect_err("unsupported resume must fail start_turn");
    assert!(
        matches!(error, AdapterError::Unsupported(_)),
        "expected Unsupported, got {error:?}"
    );
}

#[tokio::test]
async fn acp_maps_non_end_turn_stop_reasons_to_failures() {
    for (reason, expected_code) in [
        ("refusal", "refusal"),
        ("max_tokens", "max_tokens"),
        ("max_turn_requests", "max_turn_requests"),
        ("cancelled", "provider_cancelled"),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join(format!("{reason}.log"));
        let mut turn_ctx = ctx(dir.path(), &log);
        turn_ctx
            .env
            .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
        turn_ctx
            .env
            .push(("FAKE_ACP_STOP_REASON".to_owned(), reason.to_owned()));
        let (_handle, events) = turn_with(&adapter(), turn_ctx, None).await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
            "{reason} must not report success: {events:?}"
        );
        let code = events.iter().find_map(|event| match event {
            NormalizedAgentEvent::TurnFailed { error_code, .. } => Some(error_code.as_str()),
            _ => None,
        });
        assert_eq!(code, Some(expected_code), "{reason}: {events:?}");
    }
}

#[tokio::test]
async fn acp_initial_terminal_tool_call_emits_completion_with_evidence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("tool-start-terminal.log");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_COMPLETE_TOOL_AT_START".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&adapter(), turn_ctx, None).await;
    let completed = events.iter().find_map(|event| match event {
        NormalizedAgentEvent::ToolCompleted {
            tool_call_id,
            status,
            output_preview,
            exit_code,
            metadata,
        } if tool_call_id == "tool-done" => Some((
            *status,
            output_preview.clone(),
            *exit_code,
            metadata.clone(),
        )),
        _ => None,
    });
    let (status, preview, exit_code, metadata) =
        completed.expect("a tool_call already completed at creation must emit ToolCompleted");
    assert_eq!(status, ToolCallStatus::Completed);
    assert_eq!(preview.as_deref(), Some("tool finished"));
    assert_eq!(exit_code, Some(2));
    let files = metadata.expect("diff metadata").files;
    assert_eq!(files[0].path, "/tmp/one.txt");
}

#[tokio::test]
async fn acp_late_tool_input_emits_tool_input_event() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("tool-late.log");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_LATE_TOOL_INPUT".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&adapter(), turn_ctx, None).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            NormalizedAgentEvent::ToolInput { tool_call_id, input }
                if tool_call_id == "tool-late" && input == &json!({ "command": "echo late" })
        )),
        "late rawInput must emit ToolInput: {events:?}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        NormalizedAgentEvent::ToolCompleted { tool_call_id, exit_code, .. }
            if tool_call_id == "tool-late" && *exit_code == Some(0)
    )));
}

#[tokio::test]
async fn acp_plan_and_usage_updates_project_to_steps_and_cost() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("plan-usage.log");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
    turn_ctx
        .env
        .push(("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()));
    turn_ctx
        .env
        .push(("FAKE_ACP_PLAN".to_owned(), "1".to_owned()));
    turn_ctx
        .env
        .push(("FAKE_ACP_USAGE_COST".to_owned(), "1.25".to_owned()));
    let (_handle, events) = turn_with(&adapter(), turn_ctx, None).await;

    assert!(events.iter().any(|event| matches!(
        event,
        NormalizedAgentEvent::ToolStarted { name, .. } if name == "update_plan"
    )));
    let todos = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                metadata: Some(metadata),
                ..
            } if tool_call_id.starts_with("plan:") => Some(metadata.todos.clone()),
            _ => None,
        })
        .expect("plan completion with todos");
    let statuses: Vec<_> = todos.iter().map(|todo| todo.status).collect();
    assert_eq!(
        statuses,
        vec![
            braid_protocol::domain::ToolTodoStatus::Completed,
            braid_protocol::domain::ToolTodoStatus::InProgress,
            braid_protocol::domain::ToolTodoStatus::Pending,
        ]
    );

    let usage = events
        .iter()
        .find_map(|event| match event {
            NormalizedAgentEvent::TurnCompleted { usage } => usage.clone(),
            _ => None,
        })
        .expect("completed usage");
    assert_eq!(usage.total_tokens, 15);
    assert_eq!(usage.cost_usd, Some(1.25));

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
        vec![(12, 100)],
        "the usage_update occupancy and window publish as ContextUsageUpdated: {events:?}"
    );
}

#[tokio::test]
async fn acp_usage_update_without_a_window_emits_no_context_usage() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("usage-zero-window.log");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
    turn_ctx
        .env
        .push(("FAKE_ACP_USAGE_ZERO_WINDOW".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&adapter(), turn_ctx, None).await;
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, NormalizedAgentEvent::ContextUsageUpdated { .. })),
        "a zero-size usage_update must not emit context usage: {events:?}"
    );
}

#[tokio::test]
async fn acp_handshake_answers_reverse_requests_before_reader_starts() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("init-probe.log");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()));
    turn_ctx
        .env
        .push(("FAKE_ACP_INIT_PROBE".to_owned(), "1".to_owned()));
    let (_handle, events) = turn_with(&adapter(), turn_ctx, None).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. })),
        "turn should complete after a handshake reverse request: {events:?}"
    );
    let response = log_lines(&log)
        .into_iter()
        .find_map(|entry| entry.get("probe_response").cloned())
        .expect("handshake reverse request answered");
    assert_eq!(response.pointer("/error/code"), Some(&json!(-32601)));
}

#[tokio::test]
async fn acp_cancel_answers_pending_permission_with_cancelled_outcome() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("cancel-pending.log");
    let mut turn_ctx = ctx(dir.path(), &log);
    turn_ctx
        .env
        .push(("FAKE_ACP_HOLD".to_owned(), "1".to_owned()));
    let acp = adapter();
    let (tx, mut rx) = mpsc::channel(64);
    let handle = acp.start_turn(turn_ctx, tx).await.expect("start held turn");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Some(NormalizedAgentEvent::ApprovalRequested { .. }) => break,
                Some(_) => {}
                None => panic!("channel closed before approval request"),
            }
        }
    })
    .await
    .expect("approval request should arrive");

    acp.cancel(&handle).await.expect("cancel acp turn");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if log_lines(&log)
                .iter()
                .any(|entry| entry.get("permission_outcome").is_some())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("cancelled permission outcome should be logged");
    let outcome = log_lines(&log)
        .into_iter()
        .find_map(|entry| entry.get("permission_outcome").cloned())
        .expect("permission outcome");
    assert_eq!(outcome, json!({ "outcome": "cancelled" }));
}
