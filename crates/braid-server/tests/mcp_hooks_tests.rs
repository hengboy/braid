//! End-to-end coverage for the read-only hook observation MCP tools: scoped token visibility,
//! project/thread/turn filtering, scope rejection, cursor pagination semantics, validation errors
//! and the absence of write side effects.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::event_bus::thread_stream_id;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::browser::{BrowserDisplayMode, CreateBrowserSpaceRequest};
use braid_protocol::domain::{
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, TurnStatus, UserMessage,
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
    project_a: String,
    thread_a: String,
    project_b: String,
    thread_b: String,
    provider: Arc<MockProvider>,
    tick: std::sync::atomic::AtomicUsize,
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
        let runtime = Runtime::spawn(
            storage.clone(),
            providers.clone(),
            blobs.clone(),
            RuntimeConfig {
                outbox_poll_interval: Duration::from_millis(20),
                maintenance_interval: Duration::from_millis(50),
                ..RuntimeConfig::default()
            },
        )
        .await
        .expect("runtime spawns");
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

        std::fs::create_dir_all(dir.path().join("repo-a")).expect("root A");
        std::fs::create_dir_all(dir.path().join("repo-b")).expect("root B");
        let root_a = dir.path().join("repo-a");
        let root_b = dir.path().join("repo-b");
        let project_a = storage
            .create_project("Events A", root_a.to_str().expect("utf8"), "main")
            .await
            .expect("project A");
        let project_b = storage
            .create_project("Events B", root_b.to_str().expect("utf8"), "main")
            .await
            .expect("project B");
        let thread_a = create_thread(&runtime, "thread-a", &project_a.project_id).await;
        let thread_b = create_thread(&runtime, "thread-b", &project_b.project_id).await;
        Self {
            _dir: dir,
            storage,
            runtime,
            gateway,
            router,
            project_a: project_a.project_id,
            thread_a,
            project_b: project_b.project_id,
            thread_b,
            provider,
            tick: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn mint(&self, binding: ScopedTokenBinding) -> String {
        self.gateway.mint_token(binding).0
    }

    fn mint_scoped(
        &self,
        role: &str,
        project_id: Option<&str>,
        thread_id: Option<&str>,
        turn_id: Option<&str>,
        space_id: Option<&str>,
        agent_team_leaf: bool,
    ) -> String {
        self.mint(ScopedTokenBinding {
            actor: "agent".to_owned(),
            provider: Some("alpha".to_owned()),
            project_id: project_id.map(str::to_owned),
            thread_id: thread_id.map(str::to_owned),
            turn_id: turn_id.map(str::to_owned),
            space_id: space_id.map(str::to_owned),
            session_ids: Vec::new(),
            role: role.to_owned(),
            agent_team_leaf,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
            ttl_ms: 600_000,
        })
    }

    fn mint_scoped_sessions(
        &self,
        role: &str,
        project_id: Option<&str>,
        space_id: Option<&str>,
        session_ids: Vec<&str>,
    ) -> String {
        self.mint(ScopedTokenBinding {
            actor: "agent".to_owned(),
            provider: Some("alpha".to_owned()),
            project_id: project_id.map(str::to_owned),
            thread_id: None,
            turn_id: None,
            space_id: space_id.map(str::to_owned),
            session_ids: session_ids.into_iter().map(str::to_owned).collect(),
            role: role.to_owned(),
            agent_team_leaf: false,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
            ttl_ms: 600_000,
        })
    }

    async fn submit_turn(&self, thread_id: &str) -> String {
        self.provider.queue_turn(MockTurnScript::default());
        let index = self.tick.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let response = self
            .runtime
            .submit(envelope(
                &format!("message-{index}"),
                Command::MessageSubmit(MessageSubmitParams {
                    thread_id: thread_id.to_owned(),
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
        let turn_id = response.data["turn_id"]
            .as_str()
            .or_else(|| response.data["queued_turn_id"].as_str())
            .expect("turn id")
            .to_owned();
        let storage = self.storage.clone();
        let waited = turn_id.clone();
        assert!(
            wait_until(|| {
                let storage = storage.clone();
                let turn_id = waited.clone();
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
            "turn `{turn_id}` must complete"
        );
        turn_id
    }
}

async fn create_thread(runtime: &RuntimeHandle, command_id: &str, project_id: &str) -> String {
    let created = runtime
        .submit(envelope(
            command_id,
            Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: format!("Thread {command_id}"),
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
    created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned()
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

fn error_text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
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
async fn read_only_event_tools_are_listed_only_for_scoped_observation_tokens() {
    let rig = Rig::new().await;

    let scoped = rig.mint_scoped("controller", Some(&rig.project_a), None, None, None, false);
    let names = tool_names(&rig, &scoped).await;
    assert!(names.contains(&"hooks_events_list".to_owned()), "{names:?}");
    assert!(
        names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );

    let readonly = rig.mint_scoped("readonly", Some(&rig.project_a), None, None, None, false);
    let names = tool_names(&rig, &readonly).await;
    assert!(names.contains(&"hooks_events_list".to_owned()), "{names:?}");
    assert!(
        names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );

    let thread_scoped = rig.mint_scoped(
        "controller",
        Some(&rig.project_a),
        Some(&rig.thread_a),
        None,
        None,
        false,
    );
    let names = tool_names(&rig, &thread_scoped).await;
    assert!(names.contains(&"hooks_events_list".to_owned()), "{names:?}");

    let turn_scoped = rig.mint_scoped("controller", None, None, Some("turn-any"), None, false);
    let names = tool_names(&rig, &turn_scoped).await;
    assert!(names.contains(&"hooks_events_list".to_owned()), "{names:?}");

    // Space and session scoped tokens cannot be served from the persistent thread-stream event
    // source, so they neither list nor call the observation tools.
    let space_scoped = rig.mint_scoped(
        "controller",
        Some(&rig.project_a),
        None,
        None,
        Some("space-1"),
        false,
    );
    let names = tool_names(&rig, &space_scoped).await;
    assert!(
        !names.contains(&"hooks_events_list".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );
    let denied = call_tool(&rig, &space_scoped, "hooks_events_list", json!({})).await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(error_text(&denied).contains("policy_denied"), "{denied}");

    let sessions_scoped =
        rig.mint_scoped_sessions("controller", Some(&rig.project_a), None, vec!["session-1"]);
    let names = tool_names(&rig, &sessions_scoped).await;
    assert!(
        !names.contains(&"hooks_events_list".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );
    let denied = call_tool(&rig, &sessions_scoped, "hooks_events_follow", json!({})).await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(error_text(&denied).contains("policy_denied"), "{denied}");

    let session_only = rig.mint_scoped_sessions("readonly", None, None, vec!["session-1"]);
    let names = tool_names(&rig, &session_only).await;
    assert!(
        !names.contains(&"hooks_events_list".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );
    let denied = call_tool(&rig, &session_only, "hooks_events_list", json!({})).await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(error_text(&denied).contains("policy_denied"), "{denied}");

    let unscoped = rig.mint_scoped("controller", None, None, None, None, false);
    let names = tool_names(&rig, &unscoped).await;
    assert!(
        !names.contains(&"hooks_events_list".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );
    let denied = call_tool(&rig, &unscoped, "hooks_events_list", json!({})).await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(error_text(&denied).contains("policy_denied"), "{denied}");

    let agent_team_leaf = rig.mint_scoped(
        "controller",
        Some(&rig.project_a),
        Some(&rig.thread_a),
        Some("turn-leaf"),
        None,
        true,
    );
    let names = tool_names(&rig, &agent_team_leaf).await;
    assert!(
        !names.contains(&"hooks_events_list".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );
    let denied = call_tool(&rig, &agent_team_leaf, "hooks_events_list", json!({})).await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(error_text(&denied).contains("policy_denied"), "{denied}");

    let subagent = rig.mint_scoped(
        "browser_subagent",
        Some(&rig.project_a),
        Some(&rig.thread_a),
        None,
        None,
        false,
    );
    let names = tool_names(&rig, &subagent).await;
    assert!(
        !names.contains(&"hooks_events_list".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );
    let denied = call_tool(&rig, &subagent, "hooks_events_list", json!({})).await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    assert!(error_text(&denied).contains("policy_denied"), "{denied}");
}

#[tokio::test]
async fn list_and_follow_return_scoped_observation_events_with_cursors() {
    let rig = Rig::new().await;
    let turn_a_first = rig.submit_turn(&rig.thread_a).await;
    let turn_a_second = rig.submit_turn(&rig.thread_a).await;
    let turn_b = rig.submit_turn(&rig.thread_b).await;

    // Project scope sees only its own thread's observation events and exposes the stable fields.
    let project_a_token =
        rig.mint_scoped("controller", Some(&rig.project_a), None, None, None, false);
    let listed = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_list",
        json!({ "limit": 100 }),
    )
    .await;
    assert_eq!(listed["isError"], json!(false), "{listed}");
    let content = &listed["structuredContent"];
    let events = content["events"].as_array().expect("events");
    assert!(events.len() >= 2, "expected observation events: {content}");
    assert!(
        events
            .iter()
            .all(|event| event["thread_id"] == json!(rig.thread_a)),
        "project scope leaked another thread: {content}"
    );
    assert!(
        events.iter().all(|event| event["hook_event_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty())),
        "every returned record must carry a stable hook_event_id: {content}"
    );
    let completed = events
        .iter()
        .find(|event| event["event"] == json!("turn_completed"))
        .unwrap_or_else(|| panic!("missing turn_completed record: {content}"));
    assert_eq!(completed["hook_event"], json!("turn.ended"));
    assert!(
        completed["hook_event_id"]
            .as_str()
            .unwrap_or_default()
            .starts_with("turn.ended:"),
        "{completed}"
    );
    let seq = completed["seq"].as_i64().expect("seq");
    assert_eq!(completed["cursor"], json!(format!("v1:{seq}")));
    assert!(completed["occurred_at"].as_i64().is_some_and(|at| at > 0));
    assert_eq!(completed["data"]["thread_id"], json!(rig.thread_a));
    let next_cursor = content["next_cursor"].as_str().expect("next_cursor");
    assert_eq!(
        next_cursor,
        events.last().unwrap()["cursor"].as_str().unwrap()
    );
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0]["seq"].as_i64() < pair[1]["seq"].as_i64()),
        "events must be in ascending stable order: {content}"
    );

    // Thread scope still only returns that thread.
    let thread_token = rig.mint_scoped(
        "controller",
        Some(&rig.project_a),
        Some(&rig.thread_a),
        None,
        None,
        false,
    );
    let thread_list = call_tool(
        &rig,
        &thread_token,
        "hooks_events_list",
        json!({ "limit": 100 }),
    )
    .await;
    assert_eq!(thread_list["isError"], json!(false), "{thread_list}");
    assert!(
        thread_list["structuredContent"]["events"]
            .as_array()
            .expect("events")
            .iter()
            .all(|event| event["thread_id"] == json!(rig.thread_a)),
        "{thread_list}"
    );

    // A turn-scoped token resolves the turn's thread and never exposes another thread.
    let turn_token = rig.mint_scoped("controller", None, None, Some(&turn_b), None, false);
    let turn_list = call_tool(
        &rig,
        &turn_token,
        "hooks_events_list",
        json!({ "limit": 100 }),
    )
    .await;
    assert_eq!(turn_list["isError"], json!(false), "{turn_list}");
    let turn_events = turn_list["structuredContent"]["events"]
        .as_array()
        .expect("events");
    assert!(!turn_events.is_empty(), "{turn_list}");
    assert!(
        turn_events
            .iter()
            .all(|event| event["thread_id"] == json!(rig.thread_b)),
        "turn scope leaked another thread: {turn_list}"
    );
    assert!(
        turn_events
            .iter()
            .all(|event| event["data"]["turn_id"] != json!(turn_a_first)
                && event["data"]["turn_id"] != json!(turn_a_second)),
        "{turn_list}"
    );

    // A space-scoped token is rejected identically whether the space exists or belongs to another
    // project, because the persistent event source cannot bind observations to a browser space.
    let space = rig
        .gateway
        .service()
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some(rig.project_a.clone()),
            name: "Events space".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            ..Default::default()
        })
        .await
        .expect("space created");
    let space_token = rig.mint_scoped(
        "controller",
        Some(&rig.project_a),
        None,
        None,
        Some(&space.space.space_id),
        false,
    );
    let names = tool_names(&rig, &space_token).await;
    assert!(
        !names.contains(&"hooks_events_list".to_owned()),
        "{names:?}"
    );
    assert!(
        !names.contains(&"hooks_events_follow".to_owned()),
        "{names:?}"
    );
    let space_list = call_tool(
        &rig,
        &space_token,
        "hooks_events_list",
        json!({ "limit": 100 }),
    )
    .await;
    assert_eq!(space_list["isError"], json!(true), "{space_list}");
    assert!(
        error_text(&space_list).contains("policy_denied"),
        "{space_list}"
    );
    let foreign_space = rig.mint_scoped(
        "controller",
        Some(&rig.project_b),
        None,
        None,
        Some(&space.space.space_id),
        false,
    );
    let denied_space = call_tool(&rig, &foreign_space, "hooks_events_list", json!({})).await;
    assert_eq!(denied_space["isError"], json!(true), "{denied_space}");
    assert!(
        error_text(&denied_space).contains("policy_denied"),
        "{denied_space}"
    );

    // Follow paginates oldest-first after the cursor without duplicating a sequence.
    let page_one = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_follow",
        json!({ "since_cursor": "v1:0", "limit": 1 }),
    )
    .await;
    assert_eq!(page_one["isError"], json!(false), "{page_one}");
    let first_events = page_one["structuredContent"]["events"]
        .as_array()
        .expect("events");
    assert_eq!(first_events.len(), 1, "{page_one}");
    assert_eq!(page_one["structuredContent"]["has_more"], json!(true));
    let cursor_one = page_one["structuredContent"]["next_cursor"]
        .as_str()
        .expect("cursor")
        .to_owned();
    let first_seq = first_events[0]["seq"].as_i64().expect("seq");

    let page_two = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_follow",
        json!({ "since_cursor": cursor_one, "limit": 10 }),
    )
    .await;
    assert_eq!(page_two["isError"], json!(false), "{page_two}");
    let second_events = page_two["structuredContent"]["events"]
        .as_array()
        .expect("events");
    assert!(!second_events.is_empty(), "{page_two}");
    assert!(
        second_events
            .iter()
            .all(|event| event["seq"].as_i64().is_some_and(|seq| seq > first_seq)),
        "follow must not repeat earlier events: {page_two}"
    );
    let cursor_two = page_two["structuredContent"]["next_cursor"]
        .as_str()
        .expect("cursor")
        .to_owned();
    assert_ne!(cursor_one, cursor_two);

    // A new committed turn appears only after the last cursor, with no duplicates.
    let turn_a_third = rig.submit_turn(&rig.thread_a).await;
    let follow_new = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_follow",
        json!({ "since_cursor": cursor_two, "limit": 10 }),
    )
    .await;
    assert_eq!(follow_new["isError"], json!(false), "{follow_new}");
    let new_events = follow_new["structuredContent"]["events"]
        .as_array()
        .expect("events");
    assert!(!new_events.is_empty(), "{follow_new}");
    assert!(
        new_events
            .iter()
            .any(|event| event["data"]["turn_id"] == json!(turn_a_third)),
        "{follow_new}"
    );
    assert!(
        new_events
            .iter()
            .all(|event| event["data"]["turn_id"] != json!(turn_a_first)
                && event["data"]["turn_id"] != json!(turn_a_second)),
        "incremental follow must not return old events: {follow_new}"
    );

    // List returns the newest window, and list with since_cursor returns only newer events.
    let latest_one = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_list",
        json!({ "limit": 1 }),
    )
    .await;
    assert_eq!(latest_one["isError"], json!(false), "{latest_one}");
    let latest_events = latest_one["structuredContent"]["events"]
        .as_array()
        .expect("events");
    assert_eq!(latest_events.len(), 1, "{latest_one}");
    assert_eq!(latest_one["structuredContent"]["has_more"], json!(true));
    assert_eq!(latest_events[0]["data"]["turn_id"], json!(turn_a_third));

    let since_first = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_list",
        json!({ "since_cursor": format!("v1:{first_seq}"), "limit": 10 }),
    )
    .await;
    assert_eq!(since_first["isError"], json!(false), "{since_first}");
    assert!(
        since_first["structuredContent"]["events"]
            .as_array()
            .expect("events")
            .iter()
            .all(|event| event["seq"].as_i64().is_some_and(|seq| seq > first_seq)),
        "{since_first}"
    );

    // Full limit-1 follow walk advances the cursor monotonically, repeats nothing and drops nothing.
    let full = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_list",
        json!({ "limit": 200 }),
    )
    .await;
    let expected_seqs: Vec<i64> = full["structuredContent"]["events"]
        .as_array()
        .expect("events")
        .iter()
        .map(|event| event["seq"].as_i64().expect("seq"))
        .collect();
    assert!(expected_seqs.len() >= 3, "{full}");
    let mut walked = Vec::new();
    let mut walk_cursor = "v1:0".to_owned();
    for _ in 0..(expected_seqs.len() + 5) {
        let page = call_tool(
            &rig,
            &project_a_token,
            "hooks_events_follow",
            json!({ "since_cursor": walk_cursor, "limit": 1 }),
        )
        .await;
        assert_eq!(page["isError"], json!(false), "{page}");
        let page_events = page["structuredContent"]["events"]
            .as_array()
            .expect("events");
        let has_more = page["structuredContent"]["has_more"]
            .as_bool()
            .expect("has_more");
        if page_events.is_empty() {
            assert!(!has_more, "empty page must not report has_more: {page}");
            break;
        }
        assert_eq!(page_events.len(), 1, "{page}");
        let seq = page_events[0]["seq"].as_i64().expect("seq");
        walked.push(seq);
        let next = page["structuredContent"]["next_cursor"]
            .as_str()
            .expect("next_cursor")
            .to_owned();
        assert_eq!(next, format!("v1:{seq}"), "{page}");
        assert_ne!(next, walk_cursor, "cursor must advance: {page}");
        walk_cursor = next;
        if !has_more {
            assert_eq!(
                page["structuredContent"]["events"]
                    .as_array()
                    .expect("events")
                    .len(),
                1,
                "{page}"
            );
        }
    }
    assert_eq!(
        walked, expected_seqs,
        "limit-1 follow must visit every event once"
    );

    // Limits clamp and defaults are reported; invalid cursors are validation errors.
    let clamped_max = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_list",
        json!({ "limit": 9999 }),
    )
    .await;
    assert_eq!(
        clamped_max["structuredContent"]["limit"],
        json!(200),
        "{clamped_max}"
    );
    let clamped_min = call_tool(
        &rig,
        &project_a_token,
        "hooks_events_list",
        json!({ "limit": 0 }),
    )
    .await;
    assert_eq!(
        clamped_min["structuredContent"]["limit"],
        json!(1),
        "{clamped_min}"
    );
    assert_eq!(
        clamped_min["structuredContent"]["events"]
            .as_array()
            .expect("events")
            .len(),
        1,
        "{clamped_min}"
    );
    for (tool, arguments) in [
        (
            "hooks_events_list",
            json!({ "since_cursor": "not-a-cursor" }),
        ),
        ("hooks_events_follow", json!({ "since_cursor": "v1:-1" })),
        ("hooks_events_follow", json!({ "since_cursor": "v1:+1" })),
        ("hooks_events_follow", json!({ "since_cursor": "v1: 1" })),
        ("hooks_events_list", json!({ "since_cursor": 12 })),
        ("hooks_events_follow", json!({ "limit": "many" })),
    ] {
        let bad = call_tool(&rig, &project_a_token, tool, arguments).await;
        assert_eq!(bad["isError"], json!(true), "{tool}: {bad}");
        assert!(
            error_text(&bad).contains("validation_failed"),
            "{tool} must return a validation error: {bad}"
        );
    }
}

#[tokio::test]
async fn empty_event_pages_report_no_more_and_keep_the_cursor_stable() {
    let rig = Rig::new().await;
    let project_token =
        rig.mint_scoped("controller", Some(&rig.project_a), None, None, None, false);
    let followed = call_tool(
        &rig,
        &project_token,
        "hooks_events_follow",
        json!({ "since_cursor": "v1:0", "limit": 10 }),
    )
    .await;
    assert_eq!(followed["isError"], json!(false), "{followed}");
    assert_eq!(
        followed["structuredContent"]["events"],
        json!([]),
        "{followed}"
    );
    assert_eq!(
        followed["structuredContent"]["has_more"],
        json!(false),
        "{followed}"
    );
    assert_eq!(
        followed["structuredContent"]["next_cursor"],
        json!("v1:0"),
        "{followed}"
    );

    let listed = call_tool(
        &rig,
        &project_token,
        "hooks_events_list",
        json!({ "limit": 1 }),
    )
    .await;
    assert_eq!(listed["isError"], json!(false), "{listed}");
    assert_eq!(listed["structuredContent"]["events"], json!([]), "{listed}");
    assert_eq!(
        listed["structuredContent"]["has_more"],
        json!(false),
        "{listed}"
    );
}

#[tokio::test]
async fn read_only_event_tools_do_not_change_host_state() {
    let rig = Rig::new().await;
    rig.submit_turn(&rig.thread_a).await;
    let token = rig.mint_scoped(
        "controller",
        Some(&rig.project_a),
        Some(&rig.thread_a),
        None,
        None,
        false,
    );
    let stream = thread_stream_id(&rig.thread_a);
    let before_events = rig
        .storage
        .events_after(&stream, 0, i64::MAX)
        .await
        .expect("events");
    let before_turns = rig.storage.list_turns(&rig.thread_a).await.expect("turns");
    let before_thread = rig.storage.get_thread(&rig.thread_a).await.expect("thread");
    let before_approvals = rig
        .storage
        .list_pending_approvals(&rig.thread_a)
        .await
        .expect("approvals");

    for _ in 0..3 {
        let listed = call_tool(&rig, &token, "hooks_events_list", json!({ "limit": 10 })).await;
        assert_eq!(listed["isError"], json!(false), "{listed}");
        let followed = call_tool(
            &rig,
            &token,
            "hooks_events_follow",
            json!({ "since_cursor": "v1:0", "limit": 10 }),
        )
        .await;
        assert_eq!(followed["isError"], json!(false), "{followed}");
    }

    assert_eq!(
        rig.storage
            .events_after(&stream, 0, i64::MAX)
            .await
            .expect("events"),
        before_events,
        "observation polling must not commit new events"
    );
    assert_eq!(
        rig.storage.list_turns(&rig.thread_a).await.expect("turns"),
        before_turns,
        "observation polling must not create or mutate turns"
    );
    assert_eq!(
        rig.storage.get_thread(&rig.thread_a).await.expect("thread"),
        before_thread,
        "observation polling must not mutate the thread"
    );
    assert_eq!(
        rig.storage
            .list_pending_approvals(&rig.thread_a)
            .await
            .expect("approvals"),
        before_approvals,
        "observation polling must not touch approvals"
    );
}
