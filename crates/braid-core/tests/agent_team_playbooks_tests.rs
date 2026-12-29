//! Built-in Agent Team playbook definitions, state-machine transitions, human gates, review
//! budget constraints and cancellation coverage.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::ports::{AGENT_TEAM_PLUGIN_KEY, PluginRuntimeGate, ProviderRegistry};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::agent_team::{
    AgentTeamPermissionPolicy, AgentTeamPlaybookGateKind, AgentTeamPlaybookRunStatus,
    AgentTeamPlaybookStageStatus, AgentTeamWorkerStatus,
};
use braid_protocol::domain::{InteractionMode, PermissionMode, ServerEvent};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    AgentTeamPlaybookListParams, AgentTeamPlaybookListResult, AgentTeamPlaybookRunAdvanceParams,
    AgentTeamPlaybookRunAdvanceResult, AgentTeamPlaybookRunCancelParams,
    AgentTeamPlaybookRunListParams, AgentTeamPlaybookRunListResult,
    AgentTeamPlaybookRunStartParams, AgentTeamPlaybookRunStartResult, AgentTeamPolicyUpdateParams,
    Command, CommandEnvelope, CommandStatus, ThreadCreateParams,
};
use tempfile::TempDir;

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage should open")
}

async fn wait_until<F, Fut>(mut predicate: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..1000 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

struct ToggleGate(Arc<AtomicBool>);

impl PluginRuntimeGate for ToggleGate {
    fn is_plugin_active(&self, plugin_key: &str) -> bool {
        plugin_key == AGENT_TEAM_PLUGIN_KEY && self.0.load(Ordering::SeqCst)
    }
}

struct Rig {
    _dir: TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    thread_id: String,
    alpha: Arc<MockProvider>,
}

impl Rig {
    async fn new(alpha: Arc<MockProvider>, config: RuntimeConfig) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![alpha.clone()]));
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs,
            config,
            RuntimePorts::default(),
        )
        .await
        .expect("runtime spawn");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).expect("project root");
        let project_id = storage
            .create_project("Playbooks", root.to_str().expect("root"), "main")
            .await
            .expect("project")
            .project_id;
        let response = handle
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id,
                    title: "Playbook Parent".to_owned(),
                    provider: "alpha".to_owned(),
                    model: "m".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            ))
            .await
            .expect("thread create");
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let policy = handle
            .submit(envelope(
                "policy-default",
                Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                    max_concurrency: Some(4),
                    auto_merge_if_clean: None,
                    review_rounds_limit: None,
                    auto_feedback_to_lead: Some(false),
                }),
            ))
            .await
            .expect("policy");
        assert_eq!(policy.status, CommandStatus::Accepted);
        Self {
            _dir: dir,
            storage,
            handle,
            thread_id,
            alpha,
        }
    }

    async fn submit(
        &self,
        command_id: &str,
        command: Command,
    ) -> braid_protocol::rpc::CommandResponse {
        self.handle
            .submit(envelope(command_id, command))
            .await
            .expect("command answered")
    }

    async fn wait_run(
        &self,
        run_id: &str,
        predicate: impl Fn(&braid_protocol::agent_team::AgentTeamPlaybookRun) -> bool + Send + Sync,
    ) -> braid_protocol::agent_team::AgentTeamPlaybookRun {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(run) = self
                .storage
                .get_agent_team_playbook_run(run_id)
                .await
                .expect("run lookup")
                && predicate(&run)
            {
                return run;
            }
            if tokio::time::Instant::now() >= deadline {
                let last = self
                    .storage
                    .get_agent_team_playbook_run(run_id)
                    .await
                    .expect("last lookup");
                panic!("playbook run did not reach expected state: {last:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_worker_count(&self, count: usize) {
        assert!(
            wait_until(|| {
                let storage = self.storage.clone();
                let thread_id = self.thread_id.clone();
                async move {
                    storage
                        .list_agent_team_workers(&thread_id)
                        .await
                        .map(|workers| workers.len() >= count)
                        .unwrap_or(false)
                }
            })
            .await,
            "expected {count} playbook workers"
        );
    }

    async fn wait_worker_terminal(&self, worker_id: &str) {
        self.handle
            .wait_agent_team_workers(
                &self.thread_id,
                std::slice::from_ref(&worker_id.to_owned()),
                Duration::from_secs(10),
            )
            .await
            .expect("worker terminal");
    }
}

fn provider() -> Arc<MockProvider> {
    Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()))
}

#[tokio::test]
async fn playbook_list_exposes_builtin_definitions() {
    let rig = Rig::new(provider(), RuntimeConfig::default()).await;
    let response = rig
        .submit(
            "playbook-list",
            Command::AgentTeamPlaybookList(AgentTeamPlaybookListParams {}),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let list: AgentTeamPlaybookListResult =
        serde_json::from_value(response.data).expect("playbook list");
    assert_eq!(list.playbooks.len(), 3);
    let ids: Vec<&str> = list
        .playbooks
        .iter()
        .map(|playbook| playbook.playbook_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["feature-flow", "review-gate", "parallel-implement"]
    );
    assert!(list.playbooks.iter().all(|playbook| playbook.builtin));
    let feature_flow = list
        .playbooks
        .iter()
        .find(|playbook| playbook.playbook_id == "feature-flow")
        .expect("feature-flow");
    let stage_ids: Vec<&str> = feature_flow
        .stages
        .iter()
        .map(|stage| stage.stage_id.as_str())
        .collect();
    assert_eq!(
        stage_ids,
        vec!["scout", "plan", "implement", "review", "merge"]
    );
    assert_eq!(
        feature_flow.stages[0].gate,
        AgentTeamPlaybookGateKind::Automatic
    );
    assert_eq!(
        feature_flow.stages[1].gate,
        AgentTeamPlaybookGateKind::HumanConfirm
    );
    assert_eq!(
        feature_flow.stages[3].gate,
        AgentTeamPlaybookGateKind::Automatic
    );
    assert_eq!(
        feature_flow.stages[4].gate,
        AgentTeamPlaybookGateKind::HumanMerge
    );
    assert!(
        feature_flow.stages[0]
            .description
            .as_deref()
            .is_some_and(|description| description.contains("Worker Trace stage"))
    );
    assert!(
        feature_flow.stages[2]
            .description
            .as_deref()
            .is_some_and(|description| description.contains("Worker Feature/Delegate stage"))
    );
    let missing = rig
        .submit(
            "playbook-run-list-missing",
            Command::AgentTeamPlaybookRunList(AgentTeamPlaybookRunListParams {
                thread_id: "missing".to_owned(),
            }),
        )
        .await;
    assert_eq!(missing.status, CommandStatus::Rejected);
    assert_eq!(
        missing.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn feature_flow_advances_through_automatic_and_human_gates_with_budget() {
    let alpha = provider();
    for _ in 0..3 {
        alpha.queue_turn(MockTurnScript::default());
    }
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;
    let response = rig
        .submit(
            "start-feature-flow",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "feature-flow".to_owned(),
                parent_turn_id: None,
                goal: Some("ship feature".to_owned()),
                permission_mode: None,
            }),
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    let started: AgentTeamPlaybookRunStartResult =
        serde_json::from_value(response.data).expect("start result");
    let run_id = started.run.playbook_run_id.clone();
    assert_eq!(started.run.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(started.run.current_stage_index, 0);
    assert_eq!(started.run.stages.len(), 5);
    assert_eq!(
        started.run.stages[0].status,
        AgentTeamPlaybookStageStatus::Active
    );
    assert!(started.run.stages[0].worker_id.is_some());

    // Scout (automatic) completes and automatically parks on the confirm-plan human gate.
    rig.wait_worker_count(1).await;
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    assert!(
        workers[0].task_packet.goal.contains("Worker Trace stage"),
        "playbook stage routine must reach the task packet: {}",
        workers[0].task_packet.goal
    );
    rig.wait_worker_terminal(&workers[0].worker_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
        })
        .await;
    assert_eq!(
        run.stages[0].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(
        run.stages[1].status,
        AgentTeamPlaybookStageStatus::WaitingGate
    );
    assert!(run.stages[1].worker_id.is_none());

    let advanced = rig
        .submit(
            "confirm-plan",
            Command::AgentTeamPlaybookRunAdvance(AgentTeamPlaybookRunAdvanceParams {
                thread_id: rig.thread_id.clone(),
                playbook_run_id: run_id.clone(),
                note: None,
            }),
        )
        .await;
    assert_eq!(
        advanced.status,
        CommandStatus::Accepted,
        "{:?}",
        advanced.error
    );
    let advanced: AgentTeamPlaybookRunAdvanceResult =
        serde_json::from_value(advanced.data).expect("advance result");
    assert_eq!(advanced.run.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(advanced.run.current_stage_index, 2);
    assert!(advanced.run.stages[2].worker_id.is_some());
    rig.wait_worker_count(2).await;
    let implement_worker_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implement worker");
    rig.wait_worker_terminal(&implement_worker_id).await;

    // Implement (automatic) automatically activates and completes the review worker, then parks
    // on the human merge gate.
    rig.wait_worker_count(3).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 4
        })
        .await;
    let review_worker_id = run.stages[3].worker_id.clone().expect("review worker");
    rig.wait_worker_terminal(&review_worker_id).await;
    assert_eq!(run.review_round, 1);
    assert_eq!(
        run.stages[3].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(
        run.stages[4].status,
        AgentTeamPlaybookStageStatus::WaitingGate
    );

    let skipped = rig
        .submit(
            "finish-merge-skip",
            Command::AgentTeamPlaybookRunAdvance(AgentTeamPlaybookRunAdvanceParams {
                thread_id: rig.thread_id.clone(),
                playbook_run_id: run_id.clone(),
                note: Some("skip".to_owned()),
            }),
        )
        .await;
    assert_eq!(skipped.status, CommandStatus::Accepted);
    let skipped: AgentTeamPlaybookRunAdvanceResult =
        serde_json::from_value(skipped.data).expect("skip result");
    assert_eq!(skipped.run.status, AgentTeamPlaybookRunStatus::Completed);
    assert!(skipped.run.completed_at.is_some());
    assert_eq!(
        skipped.run.stages[4].status,
        AgentTeamPlaybookStageStatus::Skipped
    );
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    assert_eq!(workers.len(), 3);
    assert!(workers.iter().all(|worker| {
        worker.playbook_run_id.as_deref() == Some(run_id.as_str())
            && worker.status == AgentTeamWorkerStatus::Completed
    }));
    let contexts = rig.alpha.contexts();
    assert_eq!(contexts.len(), 3);
    assert!(
        contexts[0]
            .session_instructions
            .as_deref()
            .is_some_and(|prompt| prompt.contains("@feature-flow"))
    );
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.thread_id), 0, i64::MAX)
        .await
        .expect("events");
    assert!(events.iter().any(|entry| matches!(
        &entry.event,
        ServerEvent::AgentTeamPlaybookRunUpdated { run }
            if run.playbook_run_id == run_id
                && run.status == AgentTeamPlaybookRunStatus::Completed
    )));

    // Review round budget: the thread already consumed one review round, so a second review
    // playbook start with limit 1 is rejected.
    let policy = rig
        .submit(
            "policy-budget-one",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: None,
                auto_merge_if_clean: None,
                review_rounds_limit: Some(1),
                auto_feedback_to_lead: None,
            }),
        )
        .await;
    assert_eq!(policy.status, CommandStatus::Accepted);
    let exhausted = rig
        .submit(
            "start-review-gate-budget",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "review-gate".to_owned(),
                parent_turn_id: None,
                goal: None,
                permission_mode: None,
            }),
        )
        .await;
    assert_eq!(exhausted.status, CommandStatus::Rejected);
    let error = exhausted.error.expect("budget error");
    assert_eq!(error.code, ErrorCode::QuotaExceeded);
    assert!(error.message.contains("review_budget_exhausted"));

    let run_list = rig
        .submit(
            "playbook-run-list",
            Command::AgentTeamPlaybookRunList(AgentTeamPlaybookRunListParams {
                thread_id: rig.thread_id.clone(),
            }),
        )
        .await;
    let runs: AgentTeamPlaybookRunListResult = serde_json::from_value(run_list.data).expect("runs");
    assert_eq!(runs.runs.len(), 1);
    assert_eq!(runs.runs[0].playbook_run_id, run_id);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn playbook_cancel_cancels_active_stage_worker_and_rejects_terminal_advance() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;
    let response = rig
        .submit(
            "start-cancel",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "feature-flow".to_owned(),
                parent_turn_id: None,
                goal: Some("cancel me".to_owned()),
                permission_mode: None,
            }),
        )
        .await;
    let started: AgentTeamPlaybookRunStartResult =
        serde_json::from_value(response.data).expect("start result");
    let run_id = started.run.playbook_run_id.clone();
    rig.wait_worker_count(1).await;
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                let workers = storage
                    .list_agent_team_workers(&thread_id)
                    .await
                    .unwrap_or_default();
                workers
                    .first()
                    .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::Running)
            }
        })
        .await,
        "stage worker should be running"
    );
    let cancelled = rig
        .submit(
            "cancel-run",
            Command::AgentTeamPlaybookRunCancel(AgentTeamPlaybookRunCancelParams {
                thread_id: rig.thread_id.clone(),
                playbook_run_id: run_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    let stored = rig
        .storage
        .get_agent_team_playbook_run(&run_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(stored.status, AgentTeamPlaybookRunStatus::Cancelled);
    assert!(stored.completed_at.is_some());
    assert_eq!(
        stored.stages[0].status,
        AgentTeamPlaybookStageStatus::Skipped
    );
    let worker_id = stored.stages[0].worker_id.clone().expect("stage worker");
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = worker_id.clone();
            async move {
                storage
                    .get_agent_team_worker(&worker_id)
                    .await
                    .unwrap_or_default()
                    .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::Cancelled)
            }
        })
        .await,
        "cancel should stop the stage worker"
    );
    let advance = rig
        .submit(
            "advance-cancelled",
            Command::AgentTeamPlaybookRunAdvance(AgentTeamPlaybookRunAdvanceParams {
                thread_id: rig.thread_id.clone(),
                playbook_run_id: run_id,
                note: None,
            }),
        )
        .await;
    assert_eq!(advance.status, CommandStatus::Rejected);
    assert_eq!(
        advance.error.as_ref().map(|error| error.code),
        Some(ErrorCode::InvalidState)
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn playbook_stages_inherit_session_permission_mode() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;
    let response = rig
        .submit(
            "start-full-access-playbook",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "feature-flow".to_owned(),
                parent_turn_id: None,
                goal: Some("ship with full access".to_owned()),
                permission_mode: Some(PermissionMode::FullAccess),
            }),
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    let started: AgentTeamPlaybookRunStartResult =
        serde_json::from_value(response.data).expect("start result");
    let run_id = started.run.playbook_run_id.clone();
    let stored_thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(stored_thread.permission_mode, PermissionMode::FullAccess);

    rig.wait_worker_count(1).await;
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    let scout = workers.first().expect("scout worker");
    assert_eq!(scout.agent_id.as_deref(), Some("scout"));
    assert_eq!(
        scout.permission_policy,
        AgentTeamPermissionPolicy::FullAccess
    );
    rig.wait_worker_terminal(&scout.worker_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;

    let advanced = rig
        .submit(
            "confirm-plan",
            Command::AgentTeamPlaybookRunAdvance(AgentTeamPlaybookRunAdvanceParams {
                thread_id: rig.thread_id.clone(),
                playbook_run_id: run_id.clone(),
                note: None,
            }),
        )
        .await;
    assert_eq!(
        advanced.status,
        CommandStatus::Accepted,
        "{:?}",
        advanced.error
    );
    rig.wait_worker_count(2).await;
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    let implementer = workers
        .iter()
        .find(|worker| worker.agent_id.as_deref() == Some("implementer"))
        .expect("implementer worker");
    assert_eq!(
        implementer.permission_policy,
        AgentTeamPermissionPolicy::FullAccess
    );

    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 2 }
        })
        .await,
        "playbook stage contexts recorded"
    );
    let contexts = alpha.contexts();
    for worker_id in [&scout.worker_id, &implementer.worker_id] {
        let context = contexts
            .iter()
            .find(|context| &context.turn_id == worker_id)
            .expect("stage worker context");
        assert_eq!(context.permission_mode, PermissionMode::FullAccess);
    }
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn playbook_commands_are_gated_by_the_agent_team_plugin() {
    let open = Arc::new(AtomicBool::new(true));
    let config = RuntimeConfig {
        plugin_gate: Arc::new(ToggleGate(open.clone())),
        ..Default::default()
    };
    let rig = Rig::new(provider(), config).await;
    open.store(false, Ordering::SeqCst);
    let list = rig
        .submit(
            "blocked-playbook-list",
            Command::AgentTeamPlaybookList(AgentTeamPlaybookListParams {}),
        )
        .await;
    assert_eq!(list.status, CommandStatus::Rejected);
    assert_eq!(
        list.error.as_ref().map(|error| error.code),
        Some(ErrorCode::InvalidRequest)
    );
    let start = rig
        .submit(
            "blocked-playbook-start",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "feature-flow".to_owned(),
                parent_turn_id: None,
                goal: None,
                permission_mode: None,
            }),
        )
        .await;
    assert_eq!(start.status, CommandStatus::Rejected);
    assert_eq!(
        start.error.as_ref().map(|error| error.code),
        Some(ErrorCode::InvalidRequest)
    );
    let runs = rig
        .storage
        .list_agent_team_playbook_runs(&rig.thread_id)
        .await
        .expect("runs");
    assert!(runs.is_empty());
    rig.handle.shutdown().await;
}
