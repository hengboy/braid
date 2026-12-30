//! End-to-end coverage for the `braid-agent-team` MCP tool family, main/leaf token scoping and
//! confirmation-gated worktree merging through the host `/mcp` endpoint.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use braid_adapters::acp::browser_mcp::{BrowserMcpBinding, BrowserMcpProvider};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::{
    AGENT_TEAM_WORKTREE_ID_PREFIX, CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome,
    CheckpointRestoreRequest, CheckpointSnapshot, GitWorkspacePort, PortError, ProviderRegistry,
    WorktreeCheckout, WorktreeFinishOutcome, WorktreeFinishRequest, WorktreeMergeOutcome,
    WorktreeMergeRequest, WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::agent_team::{
    AgentTeamPermissionPolicy, AgentTeamWorkerStatus, AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::{InteractionMode, PermissionMode};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    AgentTeamPolicyUpdateParams, Command, CommandEnvelope, CommandStatus, ThreadCreateParams,
};
use braid_server::mcp::BrowserGateway;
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

#[derive(Default)]
struct FakeGitCalls {
    created: Vec<WorktreeRequest>,
    merged: Vec<WorktreeMergeRequest>,
    removed: Vec<PathBuf>,
    checkpoints: Vec<CheckpointRequest>,
}

struct FakeGit {
    root: PathBuf,
    calls: Mutex<FakeGitCalls>,
}

impl FakeGit {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            calls: Mutex::new(FakeGitCalls::default()),
        }
    }

    fn created(&self) -> Vec<WorktreeRequest> {
        self.calls.lock().expect("git calls").created.clone()
    }

    fn merged(&self) -> Vec<WorktreeMergeRequest> {
        self.calls.lock().expect("git calls").merged.clone()
    }

    fn removed(&self) -> Vec<PathBuf> {
        self.calls.lock().expect("git calls").removed.clone()
    }

    fn checkpoints(&self) -> Vec<CheckpointRequest> {
        self.calls.lock().expect("git calls").checkpoints.clone()
    }
}

#[async_trait]
impl GitWorkspacePort for FakeGit {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError> {
        self.calls
            .lock()
            .expect("git calls")
            .created
            .push(request.clone());
        let path = self.root.join(&request.workspace_id);
        std::fs::create_dir_all(&path).map_err(|error| {
            PortError::new(
                ErrorCode::Internal,
                format!("create fake agent_team worktree failed: {error}"),
            )
        })?;
        let branch_name = request
            .thread_id
            .strip_prefix(AGENT_TEAM_WORKTREE_ID_PREFIX)
            .map(|worker_id| format!("braid/agent-team-{worker_id}"))
            .unwrap_or_else(|| format!("braid/thread-{}", request.thread_id));
        Ok(WorktreeCheckout {
            branch_name,
            worktree_path: path,
            base_branch: request.base_branch.unwrap_or_else(|| "main".to_owned()),
        })
    }

    async fn remove_worktree(
        &self,
        _project_id: &str,
        worktree_path: &Path,
        _force: bool,
    ) -> Result<(), PortError> {
        self.calls
            .lock()
            .expect("git calls")
            .removed
            .push(worktree_path.to_path_buf());
        if worktree_path.exists() {
            std::fs::remove_dir_all(worktree_path).map_err(|error| {
                PortError::new(
                    ErrorCode::Internal,
                    format!("remove fake agent_team worktree failed: {error}"),
                )
            })?;
        }
        Ok(())
    }

    async fn reopen_worktree(
        &self,
        _request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, PortError> {
        Err(PortError::git_unavailable("not used"))
    }

    async fn ensure_worktree_locked(
        &self,
        _project_id: &str,
        _worktree_path: &Path,
        _reason: &str,
    ) -> Result<(), PortError> {
        Ok(())
    }

    async fn merge_worktree(
        &self,
        request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        self.calls.lock().expect("git calls").merged.push(request);
        Ok(WorktreeMergeOutcome {
            merged_commit_sha: "merged-sha".to_owned(),
        })
    }

    async fn finish_worktree(
        &self,
        request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError> {
        self.calls
            .lock()
            .expect("git calls")
            .merged
            .push(WorktreeMergeRequest {
                project_id: request.project_id,
                worktree_path: request.worktree_path,
                merge_target_branch: request.merge_target_branch,
            });
        Ok(WorktreeFinishOutcome {
            commit_sha: None,
            merged_commit_sha: "merged-sha".to_owned(),
        })
    }

    async fn create_checkpoint(
        &self,
        request: CheckpointRequest,
    ) -> Result<CheckpointSnapshot, PortError> {
        self.calls
            .lock()
            .expect("git calls")
            .checkpoints
            .push(request.clone());
        Ok(CheckpointSnapshot {
            git_ref: format!(
                "refs/braid/checkpoints/{}/{}",
                request.thread_id, request.checkpoint_id
            ),
            commit_sha: "checkpoint-sha".to_owned(),
            skipped_files: Vec::new(),
        })
    }

    async fn restore_checkpoint(
        &self,
        _request: CheckpointRestoreRequest,
    ) -> Result<CheckpointRestoreOutcome, PortError> {
        Err(PortError::git_unavailable("not used"))
    }

    async fn delete_checkpoint(&self, _request: CheckpointDeletion) -> Result<(), PortError> {
        Ok(())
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
    git: Arc<FakeGit>,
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
        let git = Arc::new(FakeGit::new(dir.path().join("worktrees")));
        let ports = RuntimePorts {
            git: git.clone(),
            ..RuntimePorts::default()
        };
        let runtime = Runtime::spawn_with_ports(
            storage.clone(),
            providers.clone(),
            blobs.clone(),
            RuntimeConfig::default(),
            ports,
        )
        .await
        .expect("runtime spawns");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).expect("project root");
        let project = storage
            .create_project("Agent Team MCP", root.to_str().expect("utf8"), "main")
            .await
            .expect("project created");
        let created = runtime
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id.clone(),
                    title: "Agent Team Parent".to_owned(),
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
            git,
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
        assert_eq!(record.turn_id.as_deref(), turn_id);
        assert_eq!(record.agent_team_leaf, agent_team_leaf);
        if agent_team_leaf {
            assert_eq!(record.role, "agent_team_leaf");
        } else {
            assert_eq!(record.role, "controller");
        }
        access.token
    }

    async fn issue_custom_token(&self, mut binding: BrowserMcpBinding) -> String {
        if binding.thread_id.is_none() {
            binding.thread_id = Some(self.thread_id.clone());
        }
        if binding.project_id.is_none() {
            binding.project_id = Some(self.project_id.clone());
        }
        let access = self
            .gateway
            .issue_access(&binding)
            .await
            .expect("browser access issued");
        access.token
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
    for _ in 0..500 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn controller_lists_agent_team_tools_and_completes_the_mcp_lifecycle() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-main"), false).await;
    let names = tool_names(&rig, &token).await;
    assert_eq!(
        names.len(),
        35,
        "18 browser tools plus 14 agent_team tools plus background_task_notify plus 2 read-only hook event tools"
    );
    assert!(
        names.contains(&"background_task_notify".to_owned()),
        "main-session controller tools must list background_task_notify"
    );
    for expected in [
        "agent_team_list_agents",
        "agent_team_spawn",
        "agent_team_wait",
        "agent_team_status",
        "agent_team_steer",
        "agent_team_cancel",
        "agent_team_merge_worktree",
        "agent_team_list_playbooks",
        "agent_team_start_playbook",
        "agent_team_advance_playbook",
        "agent_team_cancel_playbook",
        "agent_team_reply_worker",
        "agent_team_workflow_submit_plan",
        "agent_team_workflow_status",
    ] {
        assert!(names.contains(&expected.to_owned()), "missing {expected}");
    }
    assert!(
        !names.contains(&"agent_team_report_progress".to_owned())
            && !names.contains(&"agent_team_request_decision".to_owned()),
        "main-session controller tools must not list worker communication tools: {names:?}"
    );
    assert!(
        !names.contains(&"agent_team_list_roles".to_owned()),
        "legacy role tool must be removed"
    );
    assert!(names.contains(&"browser_snapshot".to_owned()));

    let listed = call_tool(&rig, &token, "agent_team_list_agents", json!({})).await;
    assert_eq!(listed["isError"], json!(false), "{listed}");
    let structured = &listed["structuredContent"];
    let agents = structured["agents"].as_array().expect("agents");
    for expected in ["scout", "implementer", "reviewer", "orchestrator"] {
        let agent = agents
            .iter()
            .find(|agent| agent["agent_id"] == json!(expected))
            .unwrap_or_else(|| panic!("missing built-in agent {expected}: {agents:?}"));
        assert!(agent["provider"].is_string());
        assert!(agent["model"].is_string());
        assert!(agent.get("reasoning_effort").is_some());
        assert!(agent["permission_policy"].is_string());
    }
    assert_eq!(structured["policy"]["max_concurrency"], json!(4));
    assert_eq!(structured["policy"]["review_rounds_limit"], json!(2));
    assert_eq!(structured["policy"]["auto_merge_if_clean"], json!(true));
    assert_eq!(structured["policy"]["auto_feedback_to_lead"], json!(true));
    assert!(
        structured["policy"].get("review_rounds_used").is_none(),
        "global policy must not carry per-thread review usage: {structured}"
    );
    assert_eq!(structured["remaining_slots"], json!(4));

    let playbooks = call_tool(&rig, &token, "agent_team_list_playbooks", json!({})).await;
    assert_eq!(playbooks["isError"], json!(false), "{playbooks}");
    let playbook_ids: Vec<&str> = playbooks["structuredContent"]["playbooks"]
        .as_array()
        .expect("playbooks")
        .iter()
        .filter_map(|playbook| playbook["playbook_id"].as_str())
        .collect();
    for expected in ["feature-flow", "review-gate", "parallel-implement"] {
        assert!(
            playbook_ids.contains(&expected),
            "missing built-in playbook {expected}: {playbook_ids:?}"
        );
    }

    rig.provider.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let spawn_held = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "title": "Held scout",
                "goal": "stay active until cancelled"
            }]
        }),
    )
    .await;
    assert_eq!(spawn_held["isError"], json!(false), "{spawn_held}");
    let held_worker = &spawn_held["structuredContent"]["workers"][0];
    let held_id = held_worker["worker_id"]
        .as_str()
        .expect("held worker id")
        .to_owned();
    assert_eq!(held_worker["parent_turn_id"], json!("turn-main"));
    assert_eq!(held_worker["trigger_source"], json!("lead_mcp"));
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            async move { !provider.contexts().is_empty() }
        })
        .await,
        "held agent_team worker should start before the quick worker"
    );

    let spawn_quick = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "agent_id": "implementer",
                "permission_policy": "full_access",
                "isolation_mode": "shared_write",
                "auto_feedback": false,
                "goal": "finish quickly",
                "read_scope": ["crates/braid-server"]
            }]
        }),
    )
    .await;
    assert_eq!(spawn_quick["isError"], json!(false), "{spawn_quick}");
    let quick_worker = &spawn_quick["structuredContent"]["workers"][0];
    let quick_id = quick_worker["worker_id"]
        .as_str()
        .expect("quick worker id")
        .to_owned();
    assert_eq!(quick_worker["agent_id"], json!("implementer"));
    assert_eq!(quick_worker["permission_policy"], json!("full_access"));
    assert_eq!(quick_worker["isolation_mode"], json!("shared_write"));
    assert_eq!(quick_worker["auto_feedback"], json!(false));

    let waited = call_tool(
        &rig,
        &token,
        "agent_team_wait",
        json!({ "worker_ids": [quick_id.clone()], "timeout_ms": 10_000 }),
    )
    .await;
    assert_eq!(waited["isError"], json!(false), "{waited}");
    assert_eq!(
        waited["structuredContent"]["workers"][0]["status"],
        json!("completed")
    );
    assert_eq!(
        waited["structuredContent"]["workers"][0]["consumed_by_wait"],
        json!(true),
        "waiting must consume the terminal result to deduplicate auto feedback"
    );

    let status = call_tool(&rig, &token, "agent_team_status", json!({})).await;
    assert_eq!(status["isError"], json!(false), "{status}");
    let workers = status["structuredContent"]["workers"]
        .as_array()
        .expect("workers");
    assert_eq!(workers.len(), 2);
    assert!(
        workers
            .iter()
            .any(|worker| worker["worker_id"] == json!(held_id))
    );
    assert!(workers.iter().any(|worker| {
        worker["worker_id"] == json!(quick_id) && worker["status"] == json!("completed")
    }));

    let steered = call_tool(
        &rig,
        &token,
        "agent_team_steer",
        json!({ "worker_id": held_id, "text": "focus on the scheduler" }),
    )
    .await;
    assert_eq!(steered["isError"], json!(false), "{steered}");

    let cancelled = call_tool(
        &rig,
        &token,
        "agent_team_cancel",
        json!({ "worker_id": held_id }),
    )
    .await;
    assert_eq!(cancelled["isError"], json!(false), "{cancelled}");
    assert_eq!(
        cancelled["structuredContent"]["worker"]["status"],
        json!("cancelled")
    );
}

#[tokio::test]
async fn agent_team_playbook_tools_start_and_cancel_a_run() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-playbook"), false).await;
    rig.provider.queue_turn(MockTurnScript::default());
    let started = call_tool(
        &rig,
        &token,
        "agent_team_start_playbook",
        json!({ "playbook_id": "review-gate", "goal": "review the patch" }),
    )
    .await;
    assert_eq!(started["isError"], json!(false), "{started}");
    let run = &started["structuredContent"]["run"];
    assert_eq!(run["playbook_id"], json!("review-gate"));
    let run_id = run["playbook_run_id"]
        .as_str()
        .expect("playbook run id")
        .to_owned();

    let listed = call_tool(&rig, &token, "agent_team_list_playbooks", json!({})).await;
    assert_eq!(listed["isError"], json!(false), "{listed}");
    assert!(
        listed["structuredContent"]["runs"]
            .as_array()
            .expect("runs")
            .iter()
            .any(|row| row["playbook_run_id"] == json!(run_id))
    );

    let cancelled = call_tool(
        &rig,
        &token,
        "agent_team_cancel_playbook",
        json!({ "playbook_run_id": run_id }),
    )
    .await;
    assert_eq!(cancelled["isError"], json!(false), "{cancelled}");
    assert_eq!(
        cancelled["structuredContent"]["run"]["status"],
        json!("cancelled")
    );
}

#[tokio::test]
async fn agent_team_mcp_spawn_inherits_main_session_permission_mode() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-full"), false).await;
    rig.provider.queue_turn(MockTurnScript::default());
    rig.provider.queue_turn(MockTurnScript::default());

    let spawned = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "permission_mode": "full_access",
            "targets": [{
                "agent_id": "scout",
                "provider": "alpha",
                "model": "model-a",
                "goal": "inspect without approval prompts"
            }]
        }),
    )
    .await;
    assert_eq!(spawned["isError"], json!(false), "{spawned}");
    let first = &spawned["structuredContent"]["workers"][0];
    let first_id = first["worker_id"].as_str().expect("worker id").to_owned();
    assert_eq!(first["permission_policy"], json!("full_access"));
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(stored.permission_mode, PermissionMode::FullAccess);
    let finished = rig
        .runtime
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&first_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker terminal");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);

    let inherited = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "agent_id": "reviewer",
                "provider": "alpha",
                "model": "model-a",
                "goal": "review without approval prompts"
            }]
        }),
    )
    .await;
    assert_eq!(inherited["isError"], json!(false), "{inherited}");
    let second = &inherited["structuredContent"]["workers"][0];
    let second_id = second["worker_id"].as_str().expect("worker id").to_owned();
    assert_eq!(
        second["permission_policy"],
        json!("full_access"),
        "a target without permission_policy must inherit the thread session mode"
    );
    let finished = rig
        .runtime
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&second_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker terminal");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);

    let contexts = rig.provider.contexts();
    for worker_id in [&first_id, &second_id] {
        let context = contexts
            .iter()
            .find(|context| &context.turn_id == worker_id)
            .expect("worker context");
        assert_eq!(context.permission_mode, PermissionMode::FullAccess);
    }
}

#[tokio::test]
async fn agent_team_mcp_playbook_inherits_main_session_permission_mode() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-playbook-full"), false).await;
    rig.provider.queue_turn(MockTurnScript::default());
    let started = call_tool(
        &rig,
        &token,
        "agent_team_start_playbook",
        json!({
            "playbook_id": "review-gate",
            "goal": "review without approval prompts",
            "permission_mode": "full_access"
        }),
    )
    .await;
    assert_eq!(started["isError"], json!(false), "{started}");
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(stored.permission_mode, PermissionMode::FullAccess);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                storage
                    .list_agent_team_workers(&thread_id)
                    .await
                    .map(|workers| !workers.is_empty())
                    .unwrap_or(false)
            }
        })
        .await,
        "playbook stage worker should be created"
    );
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    let worker = workers.first().expect("playbook stage worker");
    assert_eq!(
        worker.permission_policy,
        AgentTeamPermissionPolicy::FullAccess
    );
    let worker_id = worker.worker_id.clone();
    assert!(
        wait_until(|| {
            let provider = rig.provider.clone();
            let worker_id = worker_id.clone();
            async move {
                provider
                    .contexts()
                    .iter()
                    .any(|context| context.turn_id == worker_id)
            }
        })
        .await,
        "playbook stage worker context should be recorded"
    );
    let contexts = rig.provider.contexts();
    let context = contexts
        .iter()
        .find(|context| context.turn_id == worker_id)
        .expect("playbook worker context");
    assert_eq!(context.permission_mode, PermissionMode::FullAccess);
}

#[tokio::test]
async fn agent_team_mcp_never_downgrades_full_access_thread_or_worker() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-guard"), false).await;

    rig.provider.queue_turn(MockTurnScript::default());
    let first = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "permission_mode": "full_access",
            "targets": [{
                "agent_id": "scout",
                "provider": "alpha",
                "model": "model-a",
                "goal": "start in full access"
            }]
        }),
    )
    .await;
    assert_eq!(first["isError"], json!(false), "{first}");
    let first_id = first["structuredContent"]["workers"][0]["worker_id"]
        .as_str()
        .expect("worker id")
        .to_owned();
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(stored.permission_mode, PermissionMode::FullAccess);

    rig.provider.queue_turn(MockTurnScript::default());
    let downgraded = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "permission_mode": "supervised",
            "targets": [{
                "agent_id": "implementer",
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "goal": "must keep full access"
            }]
        }),
    )
    .await;
    assert_eq!(downgraded["isError"], json!(false), "{downgraded}");
    let second_worker = &downgraded["structuredContent"]["workers"][0];
    assert_eq!(second_worker["permission_policy"], json!("full_access"));
    let second_id = second_worker["worker_id"]
        .as_str()
        .expect("worker id")
        .to_owned();
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(
        stored.permission_mode,
        PermissionMode::FullAccess,
        "MCP permission_mode supervised must not downgrade the thread"
    );

    rig.provider.queue_turn(MockTurnScript::default());
    let started = call_tool(
        &rig,
        &token,
        "agent_team_start_playbook",
        json!({
            "playbook_id": "feature-flow",
            "goal": "playbook must keep full access",
            "permission_mode": "supervised"
        }),
    )
    .await;
    assert_eq!(started["isError"], json!(false), "{started}");
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(
        stored.permission_mode,
        PermissionMode::FullAccess,
        "MCP playbook start must not downgrade the thread"
    );
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                storage
                    .list_agent_team_workers(&thread_id)
                    .await
                    .map(|workers| {
                        workers
                            .iter()
                            .filter(|worker| worker.playbook_run_id.is_some())
                            .count()
                            >= 1
                    })
                    .unwrap_or(false)
            }
        })
        .await,
        "playbook stage worker should be created"
    );
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    let playbook_worker = workers
        .iter()
        .find(|worker| worker.playbook_run_id.is_some())
        .expect("playbook stage worker");
    assert_eq!(
        playbook_worker.permission_policy,
        AgentTeamPermissionPolicy::FullAccess
    );
    let provider = rig.provider.clone();
    let ids = [first_id, second_id, playbook_worker.worker_id.clone()];
    let ids_for_wait = ids.clone();
    assert!(
        wait_until(move || {
            let provider = provider.clone();
            let ids = ids_for_wait.clone();
            async move {
                let contexts = provider.contexts();
                ids.iter()
                    .all(|worker_id| contexts.iter().any(|context| &context.turn_id == worker_id))
            }
        })
        .await,
        "all worker contexts should start"
    );
    let contexts = rig.provider.contexts();
    for worker_id in &ids {
        let context = contexts
            .iter()
            .find(|context| &context.turn_id == worker_id)
            .expect("worker context");
        assert_eq!(context.permission_mode, PermissionMode::FullAccess);
    }
}

#[tokio::test]
async fn agent_team_leaf_token_lists_only_worker_communication_tools_and_rejects_direct_calls() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-leaf"), true).await;
    let names = tool_names(&rig, &token).await;
    assert_eq!(
        names.len(),
        20,
        "18 browser tools plus 2 worker communication tools"
    );
    assert!(
        names.contains(&"agent_team_report_progress".to_owned())
            && names.contains(&"agent_team_request_decision".to_owned()),
        "leaf tokens list the worker communication tools: {names:?}"
    );
    let other_agent_team_tools: Vec<&String> = names
        .iter()
        .filter(|name| {
            name.starts_with("agent_team_")
                && !matches!(
                    name.as_str(),
                    "agent_team_report_progress" | "agent_team_request_decision"
                )
        })
        .collect();
    assert!(
        other_agent_team_tools.is_empty(),
        "leaf tokens hide every delegation tool: {other_agent_team_tools:?}"
    );
    assert!(
        !names.contains(&"background_task_notify".to_owned()),
        "background_task_notify is hidden from a agent_team_leaf token"
    );
    assert!(
        !names.iter().any(|name| name.starts_with("hooks_")),
        "hook event tools are hidden from a agent_team_leaf token"
    );

    for tool in [
        "agent_team_list_agents",
        "agent_team_spawn",
        "agent_team_wait",
        "agent_team_status",
        "agent_team_steer",
        "agent_team_cancel",
        "agent_team_merge_worktree",
        "agent_team_list_playbooks",
        "agent_team_start_playbook",
        "agent_team_advance_playbook",
        "agent_team_cancel_playbook",
        "agent_team_reply_worker",
    ] {
        let result = call_tool(
            &rig,
            &token,
            tool,
            json!({
                "targets": [{ "provider": "alpha", "goal": "nested worker" }],
                "worker_ids": ["worker-1"],
                "worker_id": "worker-1",
                "worker_id_or_handle": "worker-1",
                "message": "nested",
                "playbook_id": "review-gate",
                "playbook_run_id": "run-1",
                "text": "nested"
            }),
        )
        .await;
        assert_eq!(result["isError"], json!(true), "{tool}: {result}");
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(
            text.contains("policy_denied"),
            "{tool} must be denied by policy: {text}"
        );
    }

    let forged = call_tool(
        &rig,
        &token,
        "agent_team_report_progress",
        json!({ "worker_nonce": "forged-nonce", "summary": "progress" }),
    )
    .await;
    assert_eq!(forged["isError"], json!(true), "{forged}");
    let text = forged["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("policy_denied"), "{text}");
}

#[tokio::test]
async fn agent_team_merge_worktree_requires_confirmation_then_merges_when_enabled() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-merge"), false).await;
    rig.provider.queue_turn(MockTurnScript::default());
    let spawned = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "isolated_write",
                "goal": "isolated work"
            }]
        }),
    )
    .await;
    assert_eq!(spawned["isError"], json!(false), "{spawned}");
    let worker = &spawned["structuredContent"]["workers"][0];
    let worker_id = worker["worker_id"].as_str().expect("worker id").to_owned();
    assert_eq!(worker["isolation_mode"], json!("isolated_worktree"));

    let finished = rig
        .runtime
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker terminal");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
    assert_eq!(
        finished[0].worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );
    let workspace = rig
        .storage
        .get_workspace(&finished[0].workspace_id)
        .await
        .expect("workspace lookup")
        .expect("workspace row");
    assert!(Path::new(&workspace.worktree_path).is_dir());
    assert_eq!(rig.git.created().len(), 1);

    let disable = rig
        .runtime
        .submit(envelope(
            "disable-auto-merge",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: None,
                auto_merge_if_clean: Some(false),
                auto_feedback_to_lead: None,
                review_rounds_limit: None,
            }),
        ))
        .await
        .expect("policy update");
    assert_eq!(disable.status, CommandStatus::Accepted, "{disable:?}");

    let blocked = call_tool(
        &rig,
        &token,
        "agent_team_merge_worktree",
        json!({ "worker_id": worker_id }),
    )
    .await;
    assert_eq!(blocked["isError"], json!(false), "{blocked}");
    assert_eq!(blocked["structuredContent"]["merged"], json!(false));
    assert_eq!(
        blocked["structuredContent"]["requires_user_confirmation"],
        json!(true)
    );
    assert!(rig.git.merged().is_empty());
    assert!(rig.git.checkpoints().is_empty());
    let stored = rig
        .storage
        .get_agent_team_worker(&worker_id)
        .await
        .expect("worker lookup")
        .expect("worker");
    assert_eq!(
        stored.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );

    let policy = rig
        .runtime
        .submit(envelope(
            "enable-auto-merge",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: None,
                auto_merge_if_clean: Some(true),
                auto_feedback_to_lead: None,
                review_rounds_limit: None,
            }),
        ))
        .await
        .expect("policy update");
    assert_eq!(policy.status, CommandStatus::Accepted, "{policy:?}");

    let merged = call_tool(
        &rig,
        &token,
        "agent_team_merge_worktree",
        json!({ "worker_id": worker_id }),
    )
    .await;
    assert_eq!(merged["isError"], json!(false), "{merged}");
    assert_eq!(merged["structuredContent"]["merged"], json!(true));
    assert_eq!(
        merged["structuredContent"]["requires_user_confirmation"],
        json!(false)
    );
    assert!(merged["structuredContent"]["checkpoint_id"].is_string());
    assert_eq!(
        merged["structuredContent"]["worker"]["worktree_merge_state"],
        json!("merged")
    );
    assert_eq!(rig.git.merged().len(), 1);
    assert_eq!(rig.git.checkpoints().len(), 1);
    assert_eq!(rig.git.removed().len(), 1);
    let stored = rig
        .storage
        .get_agent_team_worker(&worker_id)
        .await
        .expect("worker lookup")
        .expect("worker");
    assert_eq!(
        stored.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
}

#[tokio::test]
async fn agent_team_spawn_schema_documents_capabilities_and_exit_codes() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-schema"), false).await;
    let body = mcp(
        &rig,
        &token,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
    )
    .await;
    let tools = body["result"]["tools"].as_array().expect("tools array");
    let spawn = tools
        .iter()
        .find(|tool| tool["name"] == json!("agent_team_spawn"))
        .expect("agent_team_spawn tool");
    let properties = &spawn["inputSchema"]["properties"]["targets"]["items"]["properties"];
    let capabilities = properties["required_capabilities"]["description"]
        .as_str()
        .expect("required_capabilities description");
    for name in ["network", "shell", "write", "browser"] {
        assert!(
            capabilities.contains(name),
            "required_capabilities description must name `{name}`: {capabilities}"
        );
    }
    let exit_codes = properties["verify_exit_codes"]["description"]
        .as_str()
        .expect("verify_exit_codes description");
    assert!(
        exit_codes.contains("[100]") || exit_codes.contains("[0]"),
        "verify_exit_codes description must include an example mapping: {exit_codes}"
    );
}

#[tokio::test]
async fn agent_team_spawn_parses_required_capabilities_and_verify_exit_codes() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-new-fields"), false).await;
    rig.provider.queue_turn(MockTurnScript::default());
    let spawned = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "goal": "inspect with browser capability",
                "required_capabilities": [" Browser "],
                "verify_exit_codes": {
                    "exit 100": [100],
                    "cargo check": [0, 1]
                }
            }]
        }),
    )
    .await;
    assert_eq!(spawned["isError"], json!(false), "{spawned}");
    let task_packet = &spawned["structuredContent"]["workers"][0]["task_packet"];
    assert_eq!(task_packet["required_capabilities"], json!(["browser"]));
    assert_eq!(
        task_packet["verify_exit_codes"],
        json!({ "exit 100": [100], "cargo check": [0, 1] })
    );
}

#[tokio::test]
async fn agent_team_spawn_rejects_malformed_verify_exit_codes() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-bad-exit-codes"), false).await;
    for bad in [
        json!(["100"]),
        json!({ "exit 0": "0" }),
        json!({ "exit 0": ["0"] }),
        json!({ "exit 0": 0 }),
    ] {
        let result = call_tool(
            &rig,
            &token,
            "agent_team_spawn",
            json!({
                "targets": [{
                    "provider": "alpha",
                    "model": "model-a",
                    "permission_policy": "read_only",
                    "goal": "bad exit codes",
                    "verify_exit_codes": bad
                }]
            }),
        )
        .await;
        assert_eq!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        assert!(
            text.contains("validation_failed"),
            "malformed verify_exit_codes must fail validation: {text}"
        );
    }
}

#[tokio::test]
async fn agent_team_spawn_rejects_placeholder_and_read_only_network_over_mcp() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-preflight"), false).await;

    let placeholder = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "goal": "placeholder check",
                "verify_commands": ["pnpm --filter <pkg> test"]
            }]
        }),
    )
    .await;
    assert_eq!(placeholder["isError"], json!(true), "{placeholder}");
    let text = placeholder["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(text.contains("validation_failed"), "{text}");
    assert!(text.contains("<pkg>"), "{text}");

    let capability = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "goal": "network check",
                "required_capabilities": ["network"]
            }]
        }),
    )
    .await;
    assert_eq!(capability["isError"], json!(true), "{capability}");
    let text = capability["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(text.contains("validation_failed"), "{text}");
    assert!(
        text.contains("read-only worker cannot perform required capability `network`"),
        "{text}"
    );
}

#[tokio::test]
async fn agent_team_tools_require_existing_bound_thread() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-missing-thread"), false).await;
    rig.storage
        .delete_thread(&rig.thread_id)
        .await
        .expect("delete bound thread");
    let result = call_tool(&rig, &token, "agent_team_status", json!({})).await;
    assert_eq!(result["isError"], json!(true), "{result}");
    let text = result["content"][0]["text"].as_str().expect("error text");
    let body: Value = serde_json::from_str(text).expect("error json");
    assert_eq!(body["code"], json!("not_found"));
    assert!(
        body["message"]
            .as_str()
            .expect("message")
            .contains(&rig.thread_id),
        "missing thread error must name the missing thread: {body}"
    );
}

#[tokio::test]
async fn agent_team_worker_communication_tools_validate_nonce_and_scope() {
    let rig = Rig::new().await;
    let main_token = rig.issue_token(Some("turn-main"), false).await;
    rig.provider.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let spawned = call_tool(
        &rig,
        &main_token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "direction": "Auth API",
                "goal": "worker comm"
            }]
        }),
    )
    .await;
    assert_eq!(spawned["isError"], json!(false), "{spawned}");
    let worker = &spawned["structuredContent"]["workers"][0];
    let worker_id = worker["worker_id"].as_str().expect("worker id").to_owned();
    assert_eq!(worker["direction"], json!("auth-api"));
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = worker_id.clone();
            async move {
                storage
                    .get_agent_team_worker(&worker_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::Running)
            }
        })
        .await,
        "worker should be running"
    );
    let nonce = rig
        .storage
        .get_agent_team_worker_nonce(&worker_id)
        .await
        .expect("nonce lookup")
        .expect("worker nonce");
    assert_eq!(nonce.len(), 32, "128-bit lowercase hex nonce");

    let leaf_token = rig
        .issue_custom_token(BrowserMcpBinding {
            provider: "alpha".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(rig.thread_id.clone()),
            turn_id: Some("turn-worker".to_owned()),
            project_id: Some(rig.project_id.clone()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: true,
            agent_team_run_id: Some(worker_id.clone()),
            agent_team_depth: 1,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        })
        .await;
    let names = tool_names(&rig, &leaf_token).await;
    assert_eq!(names.len(), 20, "18 browser tools plus 2 comm tools");
    assert!(names.contains(&"agent_team_report_progress".to_owned()));
    assert!(names.contains(&"agent_team_request_decision".to_owned()));
    assert!(!names.contains(&"agent_team_spawn".to_owned()));
    assert!(!names.contains(&"agent_team_reply_worker".to_owned()));

    let forged = call_tool(
        &rig,
        &leaf_token,
        "agent_team_report_progress",
        json!({ "worker_nonce": "forged-nonce", "summary": "progress" }),
    )
    .await;
    assert_eq!(forged["isError"], json!(true), "{forged}");
    let text = forged["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("policy_denied"), "{text}");

    let missing_nonce = call_tool(
        &rig,
        &leaf_token,
        "agent_team_report_progress",
        json!({ "summary": "progress" }),
    )
    .await;
    let text = missing_nonce["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("validation_failed"),
        "missing nonce must fail validation: {text}"
    );

    let mismatched_run = rig
        .issue_custom_token(BrowserMcpBinding {
            provider: "alpha".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(rig.thread_id.clone()),
            turn_id: Some("turn-other".to_owned()),
            project_id: Some(rig.project_id.clone()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: true,
            agent_team_run_id: Some("other-worker".to_owned()),
            agent_team_depth: 1,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        })
        .await;
    let denied = call_tool(
        &rig,
        &mismatched_run,
        "agent_team_report_progress",
        json!({ "worker_nonce": nonce, "summary": "progress" }),
    )
    .await;
    assert_eq!(denied["isError"], json!(true), "{denied}");
    let text = denied["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("policy_denied"), "{text}");

    let report = call_tool(
        &rig,
        &leaf_token,
        "agent_team_report_progress",
        json!({ "worker_nonce": nonce, "summary": "halfway", "percent": 50 }),
    )
    .await;
    assert_eq!(report["isError"], json!(false), "{report}");
    let structured = &report["structuredContent"];
    assert_eq!(structured["worker"]["latest_progress"], json!("halfway"));
    assert!(structured["worker"]["progress_updated_at"].is_number());
    assert_eq!(structured["event"]["kind"], json!("progress"));
    assert_eq!(structured["event"]["percent"], json!(50));
    let events = rig
        .storage
        .list_agent_team_worker_events(&worker_id)
        .await
        .expect("worker events");
    assert!(
        events.iter().any(|event| event.kind
            == braid_protocol::agent_team::AgentTeamWorkerEventKind::Progress
            && event.summary == "halfway"
            && event.percent == Some(50)),
        "progress event should be persisted: {events:?}"
    );

    let decision = call_tool(
        &rig,
        &leaf_token,
        "agent_team_request_decision",
        json!({
            "worker_nonce": nonce,
            "question": "Choose an API shape",
            "options": ["A", "B"],
            "recommended_option": "A",
            "impact": "public API"
        }),
    )
    .await;
    assert_eq!(decision["isError"], json!(false), "{decision}");
    let structured = &decision["structuredContent"];
    assert_eq!(structured["decision"]["status"], json!("pending"));
    assert_eq!(
        structured["decision"]["question"],
        json!("Choose an API shape")
    );
    assert_eq!(structured["decision"]["options"], json!(["A", "B"]));
    assert_eq!(structured["decision"]["recommended_option"], json!("A"));
    assert_eq!(structured["decision"]["impact"], json!("public API"));
    assert_eq!(structured["stop_turn"], json!(true));
    let instruction = structured["instruction"].as_str().unwrap_or_default();
    assert!(
        instruction.to_lowercase().contains("stop") && instruction.to_lowercase().contains("wait"),
        "request_decision must tell the worker to stop and wait: {instruction}"
    );
    assert_eq!(
        rig.storage
            .list_agent_team_pending_worker_decisions(&worker_id)
            .await
            .expect("pending decisions")
            .len(),
        1
    );
    let events = rig
        .storage
        .list_agent_team_worker_events(&worker_id)
        .await
        .expect("worker events");
    assert!(
        events.iter().any(|event| {
            event.kind == braid_protocol::agent_team::AgentTeamWorkerEventKind::DecisionRequested
                && event.summary == "Choose an API shape"
        }),
        "decision requested event should be persisted: {events:?}"
    );

    let opencode_token = rig
        .issue_custom_token(BrowserMcpBinding {
            provider: "opencode".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(rig.thread_id.clone()),
            turn_id: Some("turn-opencode".to_owned()),
            project_id: Some(rig.project_id.clone()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: false,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        })
        .await;
    let opencode_names = tool_names(&rig, &opencode_token).await;
    assert!(
        opencode_names.contains(&"agent_team_report_progress".to_owned()),
        "opencode shared token lists comm tools: {opencode_names:?}"
    );
    let accepted = call_tool(
        &rig,
        &opencode_token,
        "agent_team_report_progress",
        json!({ "worker_nonce": nonce, "summary": "from opencode" }),
    )
    .await;
    assert_eq!(accepted["isError"], json!(false), "{accepted}");
    assert_eq!(
        accepted["structuredContent"]["worker"]["latest_progress"],
        json!("from opencode")
    );

    let opencode_other_run = rig
        .issue_custom_token(BrowserMcpBinding {
            provider: "opencode".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(rig.thread_id.clone()),
            turn_id: Some("turn-opencode-worker".to_owned()),
            project_id: Some(rig.project_id.clone()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: false,
            agent_team_run_id: Some("different-worker".to_owned()),
            agent_team_depth: 1,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        })
        .await;
    let accepted = call_tool(
        &rig,
        &opencode_other_run,
        "agent_team_report_progress",
        json!({ "worker_nonce": nonce, "summary": "from opencode run" }),
    )
    .await;
    assert_eq!(
        accepted["isError"],
        json!(false),
        "opencode shared token ignores run_id identity: {accepted}"
    );

    let wrong_project = rig
        .issue_custom_token(BrowserMcpBinding {
            provider: "opencode".to_owned(),
            actor: "agent".to_owned(),
            thread_id: Some(rig.thread_id.clone()),
            turn_id: Some("turn-opencode-other".to_owned()),
            project_id: Some("other-project".to_owned()),
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: false,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        })
        .await;
    let rejected = call_tool(
        &rig,
        &wrong_project,
        "agent_team_report_progress",
        json!({ "worker_nonce": nonce, "summary": "other project" }),
    )
    .await;
    assert_eq!(rejected["isError"], json!(true), "{rejected}");
    let text = rejected["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("policy_denied"), "{text}");

    let canceled = call_tool(
        &rig,
        &main_token,
        "agent_team_cancel",
        json!({ "worker_id": worker_id }),
    )
    .await;
    assert_eq!(canceled["isError"], json!(false), "{canceled}");
}

#[tokio::test]
async fn agent_team_reply_worker_mcp_routes_to_terminal_followup() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-main-reply"), false).await;
    rig.provider.queue_turn(MockTurnScript::default());
    let spawned = call_tool(
        &rig,
        &token,
        "agent_team_spawn",
        json!({
            "targets": [{
                "agent_id": "scout",
                "provider": "alpha",
                "model": "model-a",
                "permission_policy": "read_only",
                "goal": "finish then follow up via mcp"
            }]
        }),
    )
    .await;
    assert_eq!(spawned["isError"], json!(false), "{spawned}");
    let worker = &spawned["structuredContent"]["workers"][0];
    let worker_id = worker["worker_id"].as_str().expect("worker id").to_owned();
    let direction = worker["direction"].as_str().expect("direction").to_owned();
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = worker_id.clone();
            async move {
                storage
                    .get_agent_team_worker(&worker_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::Completed)
            }
        })
        .await,
        "worker should complete"
    );
    rig.provider.queue_turn(MockTurnScript::default());
    let reply = call_tool(
        &rig,
        &token,
        "agent_team_reply_worker",
        json!({
            "handle": format!("@scout/{direction}"),
            "message": "please continue"
        }),
    )
    .await;
    assert_eq!(reply["isError"], json!(false), "{reply}");
    assert_eq!(reply["structuredContent"]["action"], json!("followup"));
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = worker_id.clone();
            async move {
                storage
                    .list_agent_team_worker_turns(&worker_id)
                    .await
                    .ok()
                    .is_some_and(|turns| turns.iter().any(|turn| turn.ordinal == 2))
            }
        })
        .await,
        "follow-up turn is appended"
    );
}

#[tokio::test]
async fn agent_team_workflow_submit_plan_binds_artifact_and_status_reports_gate() {
    let rig = Rig::new().await;
    let token = rig.issue_token(Some("turn-workflow"), false).await;
    rig.provider.queue_turn(MockTurnScript {
        events: vec![
            braid_core::ports::NormalizedAgentEvent::TextDelta {
                text: "Scout mapped the repository\n\n**Status**: done\n**Summary**: mapped the repository\n**Evidence**: `rg --files crates` listed sources\n**Open items**: none\n\nVERDICT: done"
                    .to_owned(),
                segment_id: None,
            },
            braid_core::ports::NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let started = call_tool(
        &rig,
        &token,
        "agent_team_start_playbook",
        json!({ "playbook_id": "orchestrator-delivery", "goal": "ship the workflow" }),
    )
    .await;
    assert_eq!(started["isError"], json!(false), "{started}");
    let run_id = started["structuredContent"]["run"]["playbook_run_id"]
        .as_str()
        .expect("run id")
        .to_owned();
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let run_id = run_id.clone();
            async move {
                storage
                    .get_agent_team_playbook_run(&run_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|run| {
                        run.status
                            == braid_protocol::agent_team::AgentTeamPlaybookRunStatus::WaitingGate
                            && run.current_stage_index == 1
                    })
            }
        })
        .await,
        "research should reach the plan confirmation gate"
    );
    let submitted = call_tool(
        &rig,
        &token,
        "agent_team_workflow_submit_plan",
        json!({
            "playbook_run_id": run_id,
            "title": "Auth migration plan",
            "plan": "# Auth migration plan\n\nImplement the staged migration.",
            "directions": [
                {
                    "direction": "auth-api",
                    "goal": "Implement the auth API migration.",
                    "write_scope": ["src/auth/**"],
                    "verify_commands": ["true"]
                },
                {
                    "direction": "docs",
                    "goal": "Update the migration docs.",
                    "write_scope": ["docs/auth.md"],
                    "verify_commands": ["true"]
                }
            ]
        }),
    )
    .await;
    assert_eq!(submitted["isError"], json!(false), "{submitted}");
    let structured = &submitted["structuredContent"];
    let artifact_id = structured["artifact"]["artifact_id"]
        .as_str()
        .expect("artifact id")
        .to_owned();
    assert_eq!(structured["artifact"]["kind"], json!("plan"));
    assert_eq!(structured["artifact"]["pinned"], json!(true));
    assert_eq!(
        structured["run"]["stages"][1]["plan_artifact_id"],
        json!(artifact_id)
    );
    assert_eq!(
        structured["run"]["stages"][1]["status"],
        json!("waiting_gate")
    );
    assert_eq!(structured["run"]["status"], json!("waiting_gate"));
    let plan_directions = structured["run"]["stages"][1]["plan_directions"]
        .as_array()
        .expect("plan directions");
    assert_eq!(plan_directions.len(), 2);
    assert_eq!(plan_directions[0]["direction"], json!("auth-api"));
    assert_eq!(
        plan_directions[0]["goal"],
        json!("Implement the auth API migration.")
    );
    assert_eq!(plan_directions[0]["write_scope"], json!(["src/auth/**"]));
    assert_eq!(plan_directions[0]["verify_commands"], json!(["true"]));
    assert_eq!(plan_directions[1]["direction"], json!("docs"));
    assert_eq!(
        structured["run"]["stages"][1]["plan_scope_conflicts"],
        json!([])
    );
    let managed_plan_path = rig
        ._dir
        .path()
        .join("agent-team-plans")
        .join(&rig.thread_id)
        .join(format!("{run_id}.md"));
    assert_eq!(
        structured["artifact"]["path"],
        json!(managed_plan_path.to_string_lossy())
    );
    assert!(
        !rig._dir.path().join("repo").join(".braid").exists(),
        "managed plan must not pollute the project workspace"
    );

    let invalid = call_tool(
        &rig,
        &token,
        "agent_team_workflow_submit_plan",
        json!({
            "playbook_run_id": run_id,
            "directions": [{ "direction": "auth-api", "goal": "", "write_scope": "src" }]
        }),
    )
    .await;
    assert_eq!(invalid["isError"], json!(true), "{invalid}");
    let missing_fields = call_tool(
        &rig,
        &token,
        "agent_team_workflow_submit_plan",
        json!({ "playbook_run_id": run_id, "title": "only a title" }),
    )
    .await;
    assert_eq!(missing_fields["isError"], json!(true), "{missing_fields}");

    let listed = call_tool(&rig, &token, "agent_team_workflow_status", json!({})).await;
    assert_eq!(listed["isError"], json!(false), "{listed}");
    let status = &listed["structuredContent"];
    assert_eq!(status["run"]["playbook_run_id"], json!(run_id));
    assert_eq!(status["run"]["current_stage_index"], json!(1));
    assert_eq!(status["plan_artifact"]["artifact_id"], json!(artifact_id));
    assert!(
        status["workers"]
            .as_array()
            .expect("workers")
            .iter()
            .any(|worker| worker["agent_id"] == json!("scout"))
    );
}
