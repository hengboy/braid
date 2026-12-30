//! Verifies lightweight synthetic turns never resolve browser/agent-team MCP access.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use braid_adapters::acp::AcpAdapter;
use braid_adapters::acp::browser_mcp::{
    self, BrowserMcpAccess, BrowserMcpBinding, BrowserMcpProvider,
};
use braid_adapters::bridge::ClaudeSdkBridgeAdapter;
use braid_core::config::AcpAgentConfig;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, TurnContext};
use braid_protocol::domain::{InteractionMode, PermissionMode, UserMessage};
use serde_json::Value;
use tokio::sync::mpsc;

static RECORDED: Mutex<Vec<BrowserMcpBinding>> = Mutex::new(Vec::new());

struct RecordingBrowserProvider;

impl BrowserMcpProvider for RecordingBrowserProvider {
    fn issue_access<'a>(
        &'a self,
        binding: &'a BrowserMcpBinding,
    ) -> Pin<Box<dyn Future<Output = Option<BrowserMcpAccess>> + Send + 'a>> {
        Box::pin(async move {
            RECORDED.lock().expect("record lock").push(binding.clone());
            Some(BrowserMcpAccess {
                base_url: "http://127.0.0.1:7420".to_owned(),
                token: "scoped-isolation-token".to_owned(),
                actor: binding.actor.clone(),
                project_id: Some("project-1".to_owned()),
                thread_id: binding.thread_id.clone(),
                subagent_id: binding.subagent_id.clone(),
                restricted_browser_only: binding.restricted_browser_only,
                session_ids: binding.session_ids.clone(),
                expires_at_ms: None,
            })
        })
    }
}

fn acp_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_acp_agent.mjs")
}

fn bridge_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_sdk_bridge.mjs")
}

fn context(
    cwd: &Path,
    thread_id: &str,
    turn_id: &str,
    env: Vec<(String, String)>,
    lightweight: bool,
) -> TurnContext {
    TurnContext {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        provider_session_id: None,
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "fake-model".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: cwd.to_path_buf(),
        env,
        resolved_attachments: Vec::new(),
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight,
    }
}

async fn collect_terminal(
    mut rx: mpsc::Receiver<NormalizedAgentEvent>,
) -> Vec<NormalizedAgentEvent> {
    let mut events = Vec::new();
    let outcome = tokio::time::timeout(Duration::from_secs(10), async {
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
    .await;
    if outcome.is_err() {
        panic!("turn never reached a terminal event: {events:?}");
    }
    events
}

fn log_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read log {}: {error}", path.display()))
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("valid log JSON"))
        .collect()
}

fn completed(events: &[NormalizedAgentEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, NormalizedAgentEvent::TurnCompleted { .. }))
}

#[cfg(unix)]
#[tokio::test]
async fn lightweight_turns_never_resolve_browser_mcp_access() {
    browser_mcp::install_provider(Arc::new(RecordingBrowserProvider));
    let dir = tempfile::tempdir().expect("tempdir");

    // ACP lightweight turn: the recording provider must stay untouched and no MCP server is sent.
    let acp = AcpAdapter::new(
        "acp-fake",
        AcpAgentConfig {
            agent_id: "fake-acp".to_owned(),
            command: "node".to_owned(),
            args: vec![acp_fixture().to_string_lossy().into_owned()],
        },
    );
    let lightweight_log = dir.path().join("acp-lightweight.log");
    let env = vec![
        (
            "FAKE_ACP_LOG".to_owned(),
            lightweight_log.to_string_lossy().into_owned(),
        ),
        ("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()),
        ("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()),
    ];
    let lightweight_ctx = context(
        dir.path(),
        "braid-lightweight-901",
        "braid-lightweight-turn-901",
        env.clone(),
        true,
    );
    let (tx, rx) = mpsc::channel(64);
    let handle = acp
        .start_turn(lightweight_ctx, tx)
        .await
        .expect("start lightweight acp turn");
    let events = collect_terminal(rx).await;
    assert!(
        completed(&events),
        "lightweight acp turn failed: {events:?}"
    );
    let _ = acp.cancel(&handle).await;
    assert!(
        RECORDED.lock().expect("record lock").is_empty(),
        "lightweight acp turn must not ask for browser access: {:?}",
        RECORDED.lock().expect("record lock")
    );
    let params = log_lines(&lightweight_log)
        .into_iter()
        .find_map(|entry| entry.get("session/new_params").cloned())
        .expect("session/new logged");
    let servers = params
        .get("mcpServers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(
        servers.is_empty(),
        "lightweight acp session must carry no MCP server: {params}"
    );

    // A real ACP turn in the same process does resolve the provider, proving the recording works.
    let real_log = dir.path().join("acp-real.log");
    let real_env = vec![
        (
            "FAKE_ACP_LOG".to_owned(),
            real_log.to_string_lossy().into_owned(),
        ),
        ("FAKE_ACP_CAPABILITIES".to_owned(), "full".to_owned()),
        ("FAKE_ACP_SKIP_TOOL".to_owned(), "1".to_owned()),
    ];
    let real_ctx = context(
        dir.path(),
        "thread-real-901",
        "turn-real-901",
        real_env,
        false,
    );
    let (tx, rx) = mpsc::channel(64);
    let handle = acp
        .start_turn(real_ctx, tx)
        .await
        .expect("start real acp turn");
    let events = collect_terminal(rx).await;
    assert!(completed(&events), "real acp turn failed: {events:?}");
    let _ = acp.cancel(&handle).await;
    let recorded = RECORDED.lock().expect("record lock").clone();
    assert!(
        recorded
            .iter()
            .any(|binding| binding.thread_id.as_deref() == Some("thread-real-901")),
        "real acp turn should resolve browser access: {recorded:?}"
    );
    assert!(
        !recorded.iter().any(|binding| binding
            .thread_id
            .as_deref()
            .is_some_and(|thread| thread.starts_with("braid-lightweight-"))),
        "no lightweight thread may ever be bound: {recorded:?}"
    );
    let params = log_lines(&real_log)
        .into_iter()
        .find_map(|entry| entry.get("session/new_params").cloned())
        .expect("session/new logged");
    let servers = params
        .get("mcpServers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(
        servers
            .iter()
            .any(|server| server["name"].as_str() == Some("braid-browser")),
        "real acp session must carry braid-browser: {params}"
    );

    // Bridge lightweight turn: the sidecar receives no browser env and the provider stays untouched.
    let bridge_log = dir.path().join("bridge.log");
    let bridge = ClaudeSdkBridgeAdapter::with_command(
        "node",
        vec![
            bridge_fixture().to_string_lossy().into_owned(),
            "--log".to_owned(),
            bridge_log.to_string_lossy().into_owned(),
            "--exit-marker".to_owned(),
            dir.path()
                .join("bridge-exit.marker")
                .to_string_lossy()
                .into_owned(),
        ],
    );
    let lightweight_ctx = context(
        dir.path(),
        "braid-lightweight-902",
        "lw-trn-902",
        vec![("CLAUDE_CONFIG_DIR".to_owned(), "/isolated".to_owned())],
        true,
    );
    let (tx, rx) = mpsc::channel(32);
    let handle = bridge
        .start_turn(lightweight_ctx, tx)
        .await
        .expect("start lightweight bridge turn");
    let events = collect_terminal(rx).await;
    assert!(
        completed(&events),
        "lightweight bridge turn failed: {events:?}"
    );
    assert_eq!(
        RECORDED.lock().expect("record lock").len(),
        1,
        "lightweight bridge turn must not resolve browser access"
    );
    let params = log_lines(&bridge_log)
        .into_iter()
        .find(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("turn.start")
                && entry.pointer("/params/turn_id").and_then(Value::as_str) == Some("lw-trn-902")
        })
        .unwrap_or_else(|| panic!("lightweight turn.start missing"));
    for name in [
        "BRAID_BROWSER_TOKEN",
        "BRAID_HOST_URL",
        "BRAID_BROWSER_ACTOR",
    ] {
        assert!(
            params.pointer(&format!("/params/env/{name}")).is_none(),
            "lightweight bridge turn must not carry {name}: {params}"
        );
    }
    let _ = handle;

    // A real bridge turn still receives the scoped token from the recording provider.
    let real_ctx = context(
        dir.path(),
        "thread-real-902",
        "rx-trn-902",
        vec![("CLAUDE_CONFIG_DIR".to_owned(), "/isolated".to_owned())],
        false,
    );
    let (tx, rx) = mpsc::channel(32);
    let handle = bridge
        .start_turn(real_ctx, tx)
        .await
        .expect("start real bridge turn");
    let events = collect_terminal(rx).await;
    assert!(completed(&events), "real bridge turn failed: {events:?}");
    let params = log_lines(&bridge_log)
        .into_iter()
        .find(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("turn.start")
                && entry.pointer("/params/turn_id").and_then(Value::as_str) == Some("rx-trn-902")
        })
        .unwrap_or_else(|| panic!("real turn.start missing"));
    assert_eq!(
        params.pointer("/params/env/BRAID_BROWSER_TOKEN"),
        Some(&serde_json::json!("scoped-isolation-token")),
        "real bridge turn must carry the scoped token: {params}"
    );
    let _ = handle;
    browser_mcp::clear_provider();
}
