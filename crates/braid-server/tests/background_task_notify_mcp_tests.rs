//! End-to-end coverage for the Braid-owned `background_task_notify` MCP tool: controller scoping,
//! hook registration through the actor and refusal of leaf, non-controller and unscoped tokens.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use braid_adapters::acp::browser_mcp::{BrowserMcpBinding, BrowserMcpProvider};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::domain::{
    BackgroundTaskWakePolicy, DeliveryIntent, DispatchMode, InteractionMode, PermissionMode,
    TurnStatus, UserMessage,
};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
};
use braid_server::mcp::{BrowserGateway, ScopedTokenBinding};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const DEVICE_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

struct Rig {
    _dir: TempDir,
    storage: Storage,
    runtime: RuntimeHandle,
    gateway: Arc<BrowserGateway>,
    router: Router,
    thread_id: String,
    project_id: String,
    provider: Arc<MockProvider>,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = Storage::open(StorageConfig {
            data_dir: dir.path().to_path_buf(),
            read_timeout: Duration::from_secs(5),
            receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
        })
        .await
        .expect("storage opens");
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let provider = Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()));
        let providers: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let runtime = Runtime::spawn_with_ports(
            storage.clone(),
            providers.clone(),
            blobs.clone(),
            RuntimeConfig {
                outbox_poll_interval: Duration::from_millis(20),
                maintenance_interval: Duration::from_millis(50),
                ..RuntimeConfig::default()
            },
            RuntimePorts::default(),
        )
        .await
        .expect("runtime spawns");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).expect("project root");
        let project = storage
            .create_project("Notify MCP", root.to_str().expect("utf8"), "main")
            .await
            .expect("project created");
        let created = runtime
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id.clone(),
                    title: "Notify Parent".to_owned(),
                    provider: "alpha".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            ))
            .await
            .expect("thread create");
        assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
        let thread_id = created.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let tokens = TokenService::with_memory_token(storage.clone(), DEVICE_TOKEN);
        let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
        let identity =
            HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
        let state = ServerState::with_collaborators(
            storage.clone(),
            tokens,
            pairing,
            blobs,
            runtime.clone(),
            providers,
            identity,
            ServerConfig::loopback(),
            ServerCollaborators {
                data_dir: dir.path().to_path_buf(),
                ..ServerCollaborators::default()
            },
        );
        let gateway = BrowserGateway::new(&state);
        state.install_browser_gateway(gateway.clone());
        let router = build_router(state);
        Self {
            _dir: dir,
            storage,
            runtime,
            gateway,
            router,
            thread_id,
            project_id: project.project_id,
            provider,
        }
    }

    async fn issue_token(&self, turn_id: Option<&str>, agent_team_leaf: bool) -> String {
        let binding = BrowserMcpBinding {
            provider: "alpha".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(self.thread_id.clone()),
            turn_id: turn_id.map(str::to_owned),
            project_id: Some(self.project_id.clone()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        };
        let access = self
            .gateway
            .issue_access(&binding)
            .await
            .expect("browser access issued");
        let record = self
            .gateway
            .verify_token(&access.token)
            .expect("token stored");
        if agent_team_leaf {
            assert_eq!(record.role, "agent_team_leaf");
        } else {
            assert_eq!(record.role, "controller");
        }
        access.token
    }

    fn mint_role_token(&self, role: &str) -> String {
        self.gateway
            .mint_token(ScopedTokenBinding {
                actor: "agent".to_owned(),
                provider: Some("alpha".to_owned()),
                project_id: Some(self.project_id.clone()),
                thread_id: Some(self.thread_id.clone()),
                turn_id: Some("turn-unchecked".to_owned()),
                space_id: None,
                session_ids: Vec::new(),
                role: role.to_owned(),
                agent_team_leaf: false,
                agent_team_run_id: None,
                agent_team_depth: 0,
                agent_team_can_delegate: false,
                agent_team_max_child_depth: 0,
                ttl_ms: 600_000,
            })
            .0
    }

    async fn submit_message(&self) -> String {
        let response = self
            .runtime
            .submit(envelope(
                "message-submit",
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: self.thread_id.clone(),
                    message: UserMessage {
                        text: "run it".to_owned(),
                        attachments: Vec::new(),
                    },
                    dispatch_mode: DispatchMode::StartImmediately,
                    delivery_intent: DeliveryIntent::Auto,
                    provider: None,
                    model: None,
                    reasoning_effort: None,
                    permission_mode: None,
                    interaction_mode: None,
                }),
            ))
            .await
            .expect("message submit");
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        response.data["turn_id"]
            .as_str()
            .or_else(|| response.data["queued_turn_id"].as_str())
            .expect("turn id")
            .to_owned()
    }

    async fn start_held_turn(&self) -> String {
        self.provider.queue_turn(MockTurnScript {
            gate_start: true,
            events: vec![NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-bg".to_owned(),
                name: "Bash".to_owned(),
                input: json!({ "command": "pnpm dev" }),
            }],
            hold_until_cancel: true,
            ..Default::default()
        });
        self.submit_message().await
    }
}

async fn mcp(rig: &Rig, token: &str, body: Value) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    serde_json::from_slice(&bytes).expect("JSON response")
}

async fn tool_names(rig: &Rig, token: &str) -> Vec<String> {
    let body = mcp(
        rig,
        token,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    )
    .await;
    body["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect()
}

async fn call_tool(rig: &Rig, token: &str, name: &str, arguments: Value) -> Value {
    let body = mcp(
        rig,
        token,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }),
    )
    .await;
    assert!(body.get("error").is_none(), "unexpected rpc error: {body}");
    body["result"].clone()
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..800 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn controller_token_lists_and_registers_a_notify_hook_the_next_task_consumes() {
    let rig = Rig::new().await;
    let turn_id = rig.start_held_turn().await;
    let token = rig.issue_token(Some(&turn_id), false).await;

    let names = tool_names(&rig, &token).await;
    assert!(
        names.contains(&"background_task_notify".to_owned()),
        "main-session controller token must list background_task_notify: {names:?}"
    );

    let result = call_tool(&rig, &token, "background_task_notify", json!({})).await;
    assert_eq!(result["isError"], json!(false), "{result}");
    assert_eq!(
        result["structuredContent"],
        json!({
            "registered": true,
            "thread_id": rig.thread_id,
            "turn_id": turn_id,
        })
    );
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("registered")
    );

    rig.provider.release_start();
    let storage = rig.storage.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            async move {
                storage
                    .get_background_task("call-bg")
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|task| task.wake_policy == BackgroundTaskWakePolicy::OnCompletion)
            }
        })
        .await,
        "the MCP-registered hook must arm the next background task launched by the turn"
    );
}

#[tokio::test]
async fn completed_turn_notify_registration_is_rejected_by_the_actor() {
    let rig = Rig::new().await;
    rig.provider.queue_turn(MockTurnScript::default());
    let turn_id = rig.submit_message().await;
    let storage = rig.storage.clone();
    let completed_turn = turn_id.clone();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let turn_id = completed_turn.clone();
            async move {
                storage
                    .get_turn(&turn_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|turn| turn.status == TurnStatus::Completed)
            }
        })
        .await,
        "the turn must complete before registration"
    );

    let token = rig.issue_token(Some(&turn_id), false).await;
    let result = call_tool(&rig, &token, "background_task_notify", json!({})).await;
    assert_eq!(result["isError"], json!(true), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("invalid_state") && text.contains("terminal"),
        "a terminal turn registration must be rejected by the actor: {text}"
    );
}

#[tokio::test]
async fn agent_team_leaf_and_non_controller_tokens_are_refused() {
    let rig = Rig::new().await;
    let leaf = rig.issue_token(Some("turn-leaf"), true).await;
    let leaf_names = tool_names(&rig, &leaf).await;
    assert!(
        !leaf_names.contains(&"background_task_notify".to_owned()),
        "agent_team_leaf token must not list background_task_notify: {leaf_names:?}"
    );
    let leaf_call = call_tool(&rig, &leaf, "background_task_notify", json!({})).await;
    assert_eq!(leaf_call["isError"], json!(true), "{leaf_call}");
    let leaf_text = leaf_call["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        leaf_text.contains("policy_denied"),
        "agent_team_leaf call must be denied by policy: {leaf_text}"
    );

    for role in ["readonly", "browser_subagent"] {
        let token = rig.mint_role_token(role);
        let names = tool_names(&rig, &token).await;
        assert!(
            !names.contains(&"background_task_notify".to_owned()),
            "{role} token must not list background_task_notify: {names:?}"
        );
        let result = call_tool(&rig, &token, "background_task_notify", json!({})).await;
        assert_eq!(result["isError"], json!(true), "{role}: {result}");
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(
            text.contains("policy_denied"),
            "{role} call must be denied by policy: {text}"
        );
    }
}

#[tokio::test]
async fn controller_token_without_turn_scope_does_not_list_or_call_notify() {
    let rig = Rig::new().await;
    let token = rig.issue_token(None, false).await;
    let names = tool_names(&rig, &token).await;
    assert!(
        !names.contains(&"background_task_notify".to_owned()),
        "turn-less controller token must not list background_task_notify: {names:?}"
    );
    assert!(
        names.contains(&"agent_team_list_agents".to_owned()),
        "turn-less controller token keeps the agent_team tools"
    );
    let result = call_tool(&rig, &token, "background_task_notify", json!({})).await;
    assert_eq!(result["isError"], json!(true), "{result}");
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains("policy_denied") && text.contains("turn"),
        "turn-less call must be denied by policy: {text}"
    );

    let (threadless, _record) = rig.gateway.mint_token(ScopedTokenBinding {
        actor: "agent".to_owned(),
        provider: Some("alpha".to_owned()),
        project_id: Some(rig.project_id.clone()),
        thread_id: None,
        turn_id: Some("turn-unchecked".to_owned()),
        space_id: None,
        session_ids: Vec::new(),
        role: "controller".to_owned(),
        agent_team_leaf: false,
        agent_team_run_id: None,
        agent_team_depth: 0,
        agent_team_can_delegate: false,
        agent_team_max_child_depth: 0,
        ttl_ms: 600_000,
    });
    let names = tool_names(&rig, &threadless).await;
    assert!(
        !names.contains(&"background_task_notify".to_owned()),
        "thread-less controller token must not list background_task_notify: {names:?}"
    );
    let result = call_tool(&rig, &threadless, "background_task_notify", json!({})).await;
    assert_eq!(result["isError"], json!(true), "{result}");
}
