//! Verifies the Claude SDK bridge injects host-issued browser MCP access into turn env.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use braid_adapters::acp::browser_mcp::{
    self, BrowserMcpAccess, BrowserMcpBinding, BrowserMcpProvider,
};
use braid_adapters::bridge::ClaudeSdkBridgeAdapter;
use braid_core::ports::{NormalizedAgentEvent, ProviderAdapter, TurnContext};
use braid_protocol::domain::{InteractionMode, PermissionMode, UserMessage};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

static CAPTURED_BINDINGS: Mutex<Vec<BrowserMcpBinding>> = Mutex::new(Vec::new());

struct StaticBrowserProvider;

impl BrowserMcpProvider for StaticBrowserProvider {
    fn issue_access<'a>(
        &'a self,
        binding: &'a BrowserMcpBinding,
    ) -> Pin<Box<dyn Future<Output = Option<BrowserMcpAccess>> + Send + 'a>> {
        Box::pin(async move {
            CAPTURED_BINDINGS
                .lock()
                .expect("binding capture lock")
                .push(binding.clone());
            Some(BrowserMcpAccess {
                base_url: "http://127.0.0.1:7420".to_owned(),
                token: "scoped-bridge-token".to_owned(),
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

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_sdk_bridge.mjs")
}

#[cfg(unix)]
#[tokio::test]
async fn bridge_injects_host_browser_mcp_env_into_turn_start() {
    browser_mcp::install_provider(Arc::new(StaticBrowserProvider));
    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("browser-env.log");
    let adapter = ClaudeSdkBridgeAdapter::with_command(
        "node",
        vec![
            fixture().to_string_lossy().into_owned(),
            "--log".to_owned(),
            log.to_string_lossy().into_owned(),
            "--exit-marker".to_owned(),
            dir.path()
                .join("exit.marker")
                .to_string_lossy()
                .into_owned(),
        ],
    );
    let ctx = TurnContext {
        thread_id: "thread-bridge".to_owned(),
        turn_id: "turn-browser-env".to_owned(),
        provider_session_id: Some("session-bridge".to_owned()),
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "claude-fake".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.path().to_path_buf(),
        env: vec![("CLAUDE_CONFIG_DIR".to_owned(), "/isolated".to_owned())],
        resolved_attachments: vec![],
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: Some("run-bridge".to_owned()),
        agent_team_depth: 1,
        agent_team_can_delegate: true,
        agent_team_max_child_depth: 2,
        lightweight: false,
    };
    let (tx, mut rx) = mpsc::channel(32);
    let handle = adapter
        .start_turn(ctx, tx)
        .await
        .expect("start bridge turn");
    timeout(Duration::from_secs(5), async {
        while let Some(event) = rx.recv().await {
            if matches!(event, NormalizedAgentEvent::TurnCompleted { .. }) {
                return;
            }
        }
        panic!("turn stream ended early");
    })
    .await
    .expect("turn completes");

    let lines: Vec<Value> = std::fs::read_to_string(&log)
        .expect("read bridge log")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("log JSON"))
        .collect();
    let params = lines
        .iter()
        .find(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("turn.start")
                && entry.pointer("/params/turn_id").and_then(Value::as_str)
                    == Some("turn-browser-env")
        })
        .unwrap_or_else(|| panic!("turn.start missing: {lines:?}"));
    assert_eq!(
        params.pointer("/params/env/CLAUDE_CONFIG_DIR"),
        Some(&json!("/isolated"))
    );
    assert_eq!(
        params.pointer("/params/env/BRAID_HOST_URL"),
        Some(&json!("http://127.0.0.1:7420"))
    );
    assert_eq!(
        params.pointer("/params/env/BRAID_BROWSER_TOKEN"),
        Some(&json!("scoped-bridge-token"))
    );
    assert_eq!(
        params.pointer("/params/env/BRAID_BROWSER_ACTOR"),
        Some(&json!("claude_sdk"))
    );
    {
        let captured = CAPTURED_BINDINGS
            .lock()
            .expect("binding capture lock")
            .clone();
        let bridge_binding = captured
            .iter()
            .find(|binding| binding.turn_id.as_deref() == Some("turn-browser-env"))
            .expect("bridge binding captured");
        assert_eq!(
            bridge_binding.agent_team_run_id.as_deref(),
            Some("run-bridge")
        );
        assert_eq!(bridge_binding.agent_team_depth, 1);
        assert!(bridge_binding.agent_team_can_delegate);
        assert_eq!(bridge_binding.agent_team_max_child_depth, 2);
        assert!(!bridge_binding.agent_team_leaf);
    }

    let restricted_ctx = TurnContext {
        thread_id: "thread-bridge".to_owned(),
        turn_id: "turn-browser-restricted".to_owned(),
        provider_session_id: None,
        user_message: UserMessage {
            text: "hello".to_owned(),
            attachments: Vec::new(),
        },
        model: "claude-fake".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        cwd: dir.path().to_path_buf(),
        env: vec![
            ("CLAUDE_CONFIG_DIR".to_owned(), "/isolated".to_owned()),
            ("BRAID_BROWSER_RESTRICTED".to_owned(), "1".to_owned()),
            ("BRAID_BROWSER_SUBAGENT_ID".to_owned(), "run-1".to_owned()),
            (
                "BRAID_BROWSER_SESSION_IDS".to_owned(),
                "session-1".to_owned(),
            ),
        ],
        resolved_attachments: vec![],
        session_instructions: None,
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        lightweight: false,
    };
    let (restricted_tx, mut restricted_rx) = mpsc::channel(32);
    let restricted_handle = adapter
        .start_turn(restricted_ctx, restricted_tx)
        .await
        .expect("start restricted bridge turn");
    timeout(Duration::from_secs(5), async {
        while let Some(event) = restricted_rx.recv().await {
            if matches!(event, NormalizedAgentEvent::TurnCompleted { .. }) {
                return;
            }
        }
        panic!("restricted turn stream ended early");
    })
    .await
    .expect("restricted turn completes");

    let restricted_params = std::fs::read_to_string(&log)
        .expect("read bridge log")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).expect("log JSON"))
        .find(|entry| {
            entry.get("event").and_then(Value::as_str) == Some("turn.start")
                && entry.pointer("/params/turn_id").and_then(Value::as_str)
                    == Some("turn-browser-restricted")
        })
        .unwrap_or_else(|| panic!("restricted turn.start missing"));
    assert_eq!(
        restricted_params.pointer("/params/env/BRAID_BROWSER_RESTRICTED"),
        Some(&json!("1"))
    );
    assert_eq!(
        restricted_params.pointer("/params/env/BRAID_BROWSER_SUBAGENT_ID"),
        Some(&json!("run-1"))
    );
    assert_eq!(
        restricted_params.pointer("/params/env/BRAID_BROWSER_SESSION_IDS"),
        Some(&json!("session-1"))
    );
    browser_mcp::clear_provider();
    let _ = handle;
    let _ = restricted_handle;
}
