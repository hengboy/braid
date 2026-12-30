//! Built-in Agent Team playbook definitions, state-machine transitions, human gates, review
//! budget constraints and cancellation coverage.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::ports::{
    AgentTeamWorktreeMergeRequest, CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome,
    CheckpointRestoreRequest, CheckpointSnapshot, GitWorkspacePort, NormalizedAgentEvent,
    PortError, ProviderRegistry, WorktreeFinishOutcome, WorktreeFinishRequest,
    WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeReopenOutcome, WorktreeReopenRequest,
    WorktreeRequest,
};
use braid_core::runtime::{
    Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts, SubmitOrchestratorPlanRequest,
};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamPermissionPolicy, AgentTeamPlanDirection,
    AgentTeamPlaybookGateKind, AgentTeamPlaybookRun, AgentTeamPlaybookRunStatus,
    AgentTeamPlaybookStageStatus, AgentTeamVerdict, AgentTeamWorkerStatus,
    AgentTeamWorktreeMergeState, ThreadArtifactKind,
};
use braid_protocol::domain::{
    InteractionMode, PermissionMode, ServerEvent, ThreadTeamMode, TurnOrigin, TurnStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    AgentTeamPlaybookListParams, AgentTeamPlaybookListResult, AgentTeamPlaybookRunAdvanceParams,
    AgentTeamPlaybookRunAdvanceResult, AgentTeamPlaybookRunCancelParams,
    AgentTeamPlaybookRunListParams, AgentTeamPlaybookRunListResult,
    AgentTeamPlaybookRunStartParams, AgentTeamPlaybookRunStartResult, AgentTeamPolicyUpdateParams,
    AgentTeamWorktreeMergeParams, Command, CommandEnvelope, CommandStatus, ThreadCreateParams,
    ThreadSetTeamModeParams,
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

struct FakeGit {
    root: PathBuf,
    review_mount: PathBuf,
    diff_stat: Mutex<String>,
    changed_files: Mutex<Vec<braid_protocol::domain::ToolFileChange>>,
    merges: Mutex<Vec<AgentTeamWorktreeMergeRequest>>,
    conflicts_remaining: Mutex<u32>,
    reject_next_merge: Mutex<Option<PortError>>,
}

impl FakeGit {
    fn new(root: PathBuf) -> Self {
        let review_mount = root.join("review-mount");
        std::fs::create_dir_all(&review_mount).expect("review mount dir");
        Self {
            root,
            review_mount,
            diff_stat: Mutex::new(String::new()),
            changed_files: Mutex::new(Vec::new()),
            merges: Mutex::new(Vec::new()),
            conflicts_remaining: Mutex::new(0),
            reject_next_merge: Mutex::new(None),
        }
    }

    fn set_conflicts(&self, conflicts: u32) {
        *self.conflicts_remaining.lock().unwrap() = conflicts;
    }

    fn reject_next_merge(&self, error: PortError) {
        *self.reject_next_merge.lock().unwrap() = Some(error);
    }

    fn merges(&self) -> Vec<AgentTeamWorktreeMergeRequest> {
        self.merges.lock().unwrap().clone()
    }
}

#[async_trait]
impl GitWorkspacePort for FakeGit {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<braid_core::ports::WorktreeCheckout, PortError> {
        let path = self.root.join(format!("wt-{}", request.workspace_id));
        std::fs::create_dir_all(&path)
            .map_err(|error| PortError::new(ErrorCode::Internal, error.to_string()))?;
        let branch_name = if let Some(worker_id) = request
            .thread_id
            .strip_prefix(braid_core::ports::AGENT_TEAM_WORKTREE_ID_PREFIX)
        {
            format!("braid/agent-team-{worker_id}")
        } else {
            format!("braid/thread-{}", request.thread_id)
        };
        Ok(braid_core::ports::WorktreeCheckout {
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
        if worktree_path.exists() {
            let _ = std::fs::remove_dir_all(worktree_path);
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
        _request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        Ok(WorktreeMergeOutcome {
            merged_commit_sha: "merged-sha".to_owned(),
        })
    }

    async fn merge_agent_team_worktree(
        &self,
        request: AgentTeamWorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        self.merges.lock().unwrap().push(request);
        if let Some(error) = self.reject_next_merge.lock().unwrap().take() {
            return Err(error);
        }
        let conflict = {
            let mut remaining = self.conflicts_remaining.lock().unwrap();
            if *remaining > 0 {
                *remaining -= 1;
                true
            } else {
                false
            }
        };
        if conflict {
            return Err(PortError::new(
                ErrorCode::WorktreeConflict,
                "simulated merge conflict",
            ));
        }
        Ok(WorktreeMergeOutcome {
            merged_commit_sha: "merged-sha".to_owned(),
        })
    }

    async fn finish_worktree(
        &self,
        _request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError> {
        Ok(WorktreeFinishOutcome {
            commit_sha: None,
            merged_commit_sha: "merged-sha".to_owned(),
        })
    }

    async fn create_checkpoint(
        &self,
        request: CheckpointRequest,
    ) -> Result<CheckpointSnapshot, PortError> {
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

    fn agent_team_review_mount_path(
        &self,
        _repository_root: &Path,
        _worker_id: &str,
    ) -> Result<PathBuf, PortError> {
        Ok(self.review_mount.clone())
    }

    async fn agent_team_worktree_changed_files(
        &self,
        _project_root: &Path,
        _worktree_path: &Path,
        _base_ref: Option<&str>,
    ) -> Result<Vec<braid_protocol::domain::ToolFileChange>, PortError> {
        Ok(self.changed_files.lock().unwrap().clone())
    }

    async fn agent_team_worktree_diff_stat(
        &self,
        _project_root: &Path,
        _worktree_path: &Path,
        _base_ref: Option<&str>,
    ) -> Result<String, PortError> {
        Ok(self.diff_stat.lock().unwrap().clone())
    }
}

struct Rig {
    _dir: TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    thread_id: String,
    alpha: Arc<MockProvider>,
    git: Arc<FakeGit>,
}

impl Rig {
    async fn new(alpha: Arc<MockProvider>, config: RuntimeConfig) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![alpha.clone()]));
        let git = Arc::new(FakeGit::new(dir.path().join("worktrees")));
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs,
            config,
            RuntimePorts {
                git: git.clone(),
                ..RuntimePorts::default()
            },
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
            git,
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

    async fn workers(&self) -> Vec<braid_protocol::agent_team::AgentTeamWorkerSummary> {
        self.storage
            .list_agent_team_workers(&self.thread_id)
            .await
            .expect("workers")
    }

    /// Wait for a completed directed wake turn whose message contains `needle`.
    async fn wait_wake_turn(&self, needle: &str) -> braid_protocol::domain::Turn {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let turns = self
                .storage
                .list_turns(&self.thread_id)
                .await
                .expect("turns");
            if let Some(turn) = turns.iter().find(|turn| {
                turn.origin == Some(TurnOrigin::DirectedWake)
                    && turn.user_message.text.contains(needle)
                    && matches!(
                        turn.status,
                        TurnStatus::Completed
                            | TurnStatus::Failed
                            | TurnStatus::Cancelled
                            | TurnStatus::Interrupted
                    )
            }) {
                return turn.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                let messages: Vec<String> = turns
                    .iter()
                    .map(|turn| {
                        format!(
                            "{:?} {:?} {}",
                            turn.origin, turn.status, turn.user_message.text
                        )
                    })
                    .collect();
                panic!("directed wake turn containing `{needle}` did not complete: {messages:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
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
    assert_eq!(list.playbooks.len(), 4);
    let ids: Vec<&str> = list
        .playbooks
        .iter()
        .map(|playbook| playbook.playbook_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "feature-flow",
            "review-gate",
            "parallel-implement",
            "orchestrator-delivery"
        ]
    );
    assert!(list.playbooks.iter().all(|playbook| playbook.builtin));
    let orchestrator_delivery = list
        .playbooks
        .iter()
        .find(|playbook| playbook.playbook_id == "orchestrator-delivery")
        .expect("orchestrator-delivery");
    let orchestrator_stage_ids: Vec<&str> = orchestrator_delivery
        .stages
        .iter()
        .map(|stage| stage.stage_id.as_str())
        .collect();
    assert_eq!(
        orchestrator_stage_ids,
        vec!["research", "plan_confirm", "implement", "review", "deliver"]
    );
    assert_eq!(
        orchestrator_delivery.stages[0].gate,
        AgentTeamPlaybookGateKind::Automatic
    );
    assert_eq!(
        orchestrator_delivery.stages[0].agent_id.as_deref(),
        Some("scout")
    );
    assert_eq!(
        orchestrator_delivery.stages[0].expected_verdict.as_deref(),
        Some("done")
    );
    assert_eq!(
        orchestrator_delivery.stages[1].gate,
        AgentTeamPlaybookGateKind::HumanConfirm
    );
    assert!(orchestrator_delivery.stages[1].agent_id.is_none());
    assert!(orchestrator_delivery.stages[1].expected_verdict.is_none());
    assert_eq!(
        orchestrator_delivery.stages[2].gate,
        AgentTeamPlaybookGateKind::Automatic
    );
    assert_eq!(
        orchestrator_delivery.stages[2].agent_id.as_deref(),
        Some("implementer")
    );
    assert_eq!(
        orchestrator_delivery.stages[2].expected_verdict.as_deref(),
        Some("done")
    );
    assert_eq!(
        orchestrator_delivery.stages[3].gate,
        AgentTeamPlaybookGateKind::Automatic
    );
    assert_eq!(
        orchestrator_delivery.stages[3].agent_id.as_deref(),
        Some("reviewer")
    );
    assert_eq!(
        orchestrator_delivery.stages[3].expected_verdict.as_deref(),
        Some("approved")
    );
    assert_eq!(
        orchestrator_delivery.stages[4].gate,
        AgentTeamPlaybookGateKind::Automatic
    );
    assert!(orchestrator_delivery.stages[4].agent_id.is_none());
    assert!(orchestrator_delivery.stages[4].expected_verdict.is_none());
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
async fn orchestrator_full_access_playbook_stages_inherit_full_access_for_all_roles() {
    let alpha = provider();
    for _ in 0..3 {
        alpha.queue_turn(MockTurnScript::default());
    }
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;
    let mode = rig
        .submit(
            "set-orchestrator-mode",
            Command::ThreadSetTeamMode(ThreadSetTeamModeParams {
                thread_id: rig.thread_id.clone(),
                mode: ThreadTeamMode::Orchestrator,
            }),
        )
        .await;
    assert_eq!(mode.status, CommandStatus::Accepted, "{mode:?}");

    let response = rig
        .submit(
            "start-full-access-feature-flow",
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
    let scout_id = rig
        .workers()
        .await
        .into_iter()
        .find(|worker| worker.agent_id.as_deref() == Some("scout"))
        .expect("research scout")
        .worker_id;
    rig.wait_worker_terminal(&scout_id).await;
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
    let implementer_id = rig
        .workers()
        .await
        .into_iter()
        .find(|worker| worker.agent_id.as_deref() == Some("implementer"))
        .expect("implementer worker")
        .worker_id;
    rig.wait_worker_terminal(&implementer_id).await;

    rig.wait_worker_count(3).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 4
    })
    .await;
    let workers = rig.workers().await;
    let reviewer = workers
        .iter()
        .find(|worker| worker.agent_id.as_deref() == Some("reviewer"))
        .expect("reviewer worker");
    rig.wait_worker_terminal(&reviewer.worker_id).await;

    for worker in &workers {
        assert_eq!(
            worker.permission_policy,
            AgentTeamPermissionPolicy::FullAccess,
            "{} stage worker must inherit full_access",
            worker.agent_id.as_deref().unwrap_or("unknown")
        );
    }
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 3 }
        })
        .await,
        "all stage turn contexts recorded"
    );
    let contexts = alpha.contexts();
    for worker in &workers {
        let context = contexts
            .iter()
            .find(|context| context.turn_id == worker.worker_id)
            .expect("stage worker context");
        assert_eq!(
            context.permission_mode,
            PermissionMode::FullAccess,
            "{} worker turn must use FullAccess",
            worker.agent_id.as_deref().unwrap_or("unknown")
        );
    }
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn leader_mcp_playbook_start_cannot_downgrade_full_access_thread() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET permission_mode = 'full_access' WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("set thread full access");

    let response = rig
        .submit(
            "start-supervised-playbook-on-full-access",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "feature-flow".to_owned(),
                parent_turn_id: None,
                goal: Some("attempt downgrade".to_owned()),
                permission_mode: Some(PermissionMode::Supervised),
            }),
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    let stored_thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(
        stored_thread.permission_mode,
        PermissionMode::FullAccess,
        "a Leader MCP playbook start must not downgrade a FullAccess thread"
    );

    rig.wait_worker_count(1).await;
    let workers = rig.workers().await;
    let scout = workers.first().expect("research scout");
    assert_eq!(
        scout.permission_policy,
        AgentTeamPermissionPolicy::FullAccess
    );
    rig.wait_worker_terminal(&scout.worker_id).await;
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            let worker_id = scout.worker_id.clone();
            async move {
                alpha
                    .contexts()
                    .iter()
                    .any(|context| context.turn_id == worker_id)
            }
        })
        .await,
        "scout context recorded"
    );
    let context = alpha
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == scout.worker_id)
        .expect("scout context");
    assert_eq!(context.permission_mode, PermissionMode::FullAccess);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn playbook_commands_work_as_core_features_without_a_plugin_gate() {
    let rig = Rig::new(provider(), RuntimeConfig::default()).await;
    let list = rig
        .submit(
            "core-playbook-list",
            Command::AgentTeamPlaybookList(AgentTeamPlaybookListParams {}),
        )
        .await;
    assert_eq!(list.status, CommandStatus::Accepted);
    let list: AgentTeamPlaybookListResult =
        serde_json::from_value(list.data).expect("playbook list");
    assert_eq!(list.playbooks.len(), 4);
    rig.handle.shutdown().await;
}

const SCOUT_DONE_REPORT: &str = "Scout mapped the repository\n\n**Status**: done\n**Summary**: mapped the repository\n**Evidence**: `rg --files crates` listed the source files\n**Open items**: none\n\nVERDICT: done";
const IMPLEMENT_DONE_REPORT: &str = "Implemented the change\n\n**Status**: done\n**Summary**: implemented the change\n**Evidence**: ran `cargo test -p braid-core` and inspected `src/feature.rs`\n**Open items**: none\n\nVERDICT: done";
const REVIEW_CHANGES_REPORT: &str =
    "Found a blocking missing edge case\nVERDICT: changes_requested";
const REVIEW_APPROVED_REPORT: &str = "Reviewed the change\n\n**Status**: approved\n**Summary**: verified the change\n**Evidence**: ran `cargo test -p braid-core` and inspected `src/feature.rs` line 1\n**Open items**: none\n\nVERDICT: approved";
const REVIEW_BLOCKED_REPORT: &str = "Review blocked on missing inputs\nVERDICT: blocked";
const IMPLEMENT_BLOCKED_REPORT: &str = "Could not complete the change\nVERDICT: blocked";

fn worker_report_turn(text: &str) -> MockTurnScript {
    MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: text.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    }
}

async fn start_orchestrator_delivery(rig: &Rig, goal: &str) -> AgentTeamPlaybookRun {
    let response = rig
        .submit(
            "start-orchestrator-delivery",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "orchestrator-delivery".to_owned(),
                parent_turn_id: None,
                goal: Some(goal.to_owned()),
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
    started.run
}

async fn submit_plan(
    rig: &Rig,
    run_id: &str,
    content: Option<&str>,
    directions: Vec<AgentTeamPlanDirection>,
) -> serde_json::Value {
    rig.handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.to_owned()),
            artifact_id: None,
            title: Some("Implementation Plan".to_owned()),
            path: None,
            content: content.map(str::to_owned),
            directions,
        })
        .await
        .expect("plan submission should be accepted")
}

fn plan_direction(
    direction: &str,
    goal: &str,
    write_scope: &[&str],
    verify_commands: &[&str],
) -> AgentTeamPlanDirection {
    AgentTeamPlanDirection {
        direction: direction.to_owned(),
        goal: goal.to_owned(),
        write_scope: write_scope
            .iter()
            .map(|entry| (*entry).to_owned())
            .collect(),
        verify_commands: verify_commands
            .iter()
            .map(|entry| (*entry).to_owned())
            .collect(),
    }
}

async fn advance_playbook(
    rig: &Rig,
    run_id: &str,
    note: Option<&str>,
) -> braid_protocol::rpc::CommandResponse {
    static ADVANCE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let command_id = format!(
        "advance-playbook-{}",
        ADVANCE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    );
    rig.submit(
        &command_id,
        Command::AgentTeamPlaybookRunAdvance(AgentTeamPlaybookRunAdvanceParams {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: run_id.to_owned(),
            note: note.map(str::to_owned),
        }),
    )
    .await
}

async fn advance_plan_confirm(rig: &Rig, run_id: &str) -> AgentTeamPlaybookRunAdvanceResult {
    let has_plan = rig
        .storage
        .get_agent_team_playbook_run(run_id)
        .await
        .expect("run lookup")
        .and_then(|run| {
            run.stages
                .iter()
                .find(|stage| stage.stage_id == "plan_confirm")
                .and_then(|stage| stage.plan_artifact_id.clone())
        })
        .is_some();
    if !has_plan {
        submit_plan(
            rig,
            run_id,
            Some("# Implementation Plan\n\nShip the change."),
            Vec::new(),
        )
        .await;
    }
    let response = advance_playbook(rig, run_id, None).await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    serde_json::from_value(response.data).expect("advance result")
}

async fn worker_by_id(
    rig: &Rig,
    worker_id: &str,
) -> braid_protocol::agent_team::AgentTeamWorkerSummary {
    rig.storage
        .get_agent_team_worker(worker_id)
        .await
        .expect("worker lookup")
        .expect("worker row")
}

async fn wait_worker_turns(rig: &Rig, worker_id: &str, count: i64) {
    let storage = rig.storage.clone();
    let worker_id = worker_id.to_owned();
    assert!(
        wait_until(|| {
            let storage = storage.clone();
            let worker_id = worker_id.clone();
            async move {
                storage
                    .get_agent_team_worker(&worker_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|worker| worker.turn_count >= count)
            }
        })
        .await,
        "expected worker {worker_id} to reach {count} turns"
    );
}

#[tokio::test]
async fn orchestrator_delivery_happy_path_rework_and_automatic_delivery() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_CHANGES_REPORT));
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "ship the orchestrator flow").await;
    let run_id = started.playbook_run_id.clone();
    assert_eq!(started.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(started.current_stage_index, 0);
    assert_eq!(
        started.stages[0].status,
        AgentTeamPlaybookStageStatus::Active
    );
    let scout_id = started.stages[0].worker_id.clone().expect("scout worker");
    assert_eq!(started.stages[0].worker_ids, vec![scout_id.clone()]);

    rig.wait_worker_count(1).await;
    let scout = worker_by_id(&rig, &scout_id).await;
    assert_eq!(scout.direction.as_deref(), Some("research"));
    rig.wait_worker_terminal(&scout_id).await;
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

    let research_wake = rig.wait_wake_turn("agent_team_workflow_submit_plan").await;
    assert!(research_wake.user_message.text.contains("plan_confirm"));
    assert!(
        research_wake
            .user_message
            .text
            .contains("orchestrator-delivery")
    );

    let advanced = advance_plan_confirm(&rig, &run_id).await;
    assert_eq!(advanced.run.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(advanced.run.current_stage_index, 2);
    let implementer_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implementer");
    assert_eq!(
        advanced.run.stages[2].worker_ids,
        vec![implementer_id.clone()]
    );
    rig.wait_worker_count(2).await;
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(implementer.agent_id.as_deref(), Some("implementer"));
    assert_eq!(
        implementer.isolation_mode,
        AgentTeamIsolationMode::IsolatedWorktree
    );
    assert_eq!(
        implementer.playbook_run_id.as_deref(),
        Some(run_id.as_str())
    );
    assert_eq!(implementer.stage_id.as_deref(), Some("implement"));
    let digest = implementer
        .task_packet
        .handoff_digest
        .as_deref()
        .expect("implementer handoff digest");
    assert!(
        digest.contains("Plan Artifact Content (Implementation Plan):")
            && digest.contains("Ship the change."),
        "{digest}"
    );

    rig.wait_worker_terminal(&implementer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.current_stage_index == 3 && run.stages[3].worker_id.is_some()
        })
        .await;
    assert_eq!(
        run.stages[2].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(run.stages[3].status, AgentTeamPlaybookStageStatus::Active);
    rig.wait_worker_count(3).await;
    let reviewer_id = run.stages[3].worker_id.clone().expect("reviewer");
    assert!(run.stages[3].worker_ids.contains(&reviewer_id));
    let reviewer = worker_by_id(&rig, &reviewer_id).await;
    assert_eq!(reviewer.agent_id.as_deref(), Some("reviewer"));
    assert_eq!(
        reviewer.task_packet.workspace_from_worker_id.as_deref(),
        Some(implementer_id.as_str())
    );
    assert_eq!(reviewer.stage_id.as_deref(), Some("review"));

    rig.wait_worker_terminal(&reviewer_id).await;
    let run = rig
        .wait_run(&run_id, |run| run.stages[3].rework_count == 1)
        .await;
    assert_eq!(run.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(run.current_stage_index, 3);
    wait_worker_turns(&rig, &implementer_id, 2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(implementer.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(implementer.verdict, Some(AgentTeamVerdict::Done));
    let implementer_turns = rig
        .storage
        .list_agent_team_worker_turns(&implementer_id)
        .await
        .expect("implementer turns");
    assert!(
        implementer_turns[1]
            .user_message
            .text
            .contains("Review round 1")
    );

    wait_worker_turns(&rig, &reviewer_id, 2).await;
    rig.wait_worker_terminal(&reviewer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Completed
        })
        .await;
    assert!(run.completed_at.is_some());
    assert_eq!(run.current_stage_index, 4);
    assert_eq!(
        run.stages[2].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(
        run.stages[3].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(
        run.stages[4].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(run.review_round, 2);
    assert_eq!(run.stages[3].rework_count, 1);
    assert_eq!(rig.git.merges().len(), 1);
    let reviewer_turns = rig
        .storage
        .list_agent_team_worker_turns(&reviewer_id)
        .await
        .expect("reviewer turns");
    assert!(
        reviewer_turns[1]
            .user_message
            .text
            .contains("Re-review round 2")
    );
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    let final_wake = rig.wait_wake_turn("completed all playbook stages").await;
    assert!(
        final_wake
            .user_message
            .text
            .contains("final delivery report")
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_review_budget_exhausted_pauses_without_rework() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_CHANGES_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;
    let policy = rig
        .submit(
            "policy-limit-one",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: None,
                auto_merge_if_clean: None,
                review_rounds_limit: Some(1),
                auto_feedback_to_lead: None,
            }),
        )
        .await;
    assert_eq!(policy.status, CommandStatus::Accepted);

    let started = start_orchestrator_delivery(&rig, "limit review budget").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    let implementer_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implementer");
    rig.wait_worker_count(2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.current_stage_index == 3 && run.stages[3].worker_id.is_some()
        })
        .await;
    let reviewer_id = run.stages[3].worker_id.clone().expect("reviewer");
    rig.wait_worker_terminal(&reviewer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Paused
        })
        .await;
    assert_eq!(run.current_stage_index, 3);
    assert_eq!(run.review_round, 1);
    assert_eq!(run.stages[3].rework_count, 0);
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(implementer.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(implementer.turn_count, 1);
    let budget_wake = rig.wait_wake_turn("review budget is exhausted").await;
    assert!(
        budget_wake
            .user_message
            .text
            .contains("review_rounds_limit")
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_blocked_reviewer_pauses_run() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_BLOCKED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "blocked reviewer").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    let implementer_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implementer");
    rig.wait_worker_count(2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.current_stage_index == 3 && run.stages[3].worker_id.is_some()
        })
        .await;
    let reviewer_id = run.stages[3].worker_id.clone().expect("reviewer");
    rig.wait_worker_terminal(&reviewer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Paused
        })
        .await;
    assert_eq!(run.current_stage_index, 3);
    assert_eq!(run.stages[3].rework_count, 0);
    let reviewer = worker_by_id(&rig, &reviewer_id).await;
    assert_eq!(reviewer.verdict, Some(AgentTeamVerdict::Blocked));
    let blocked_wake = rig.wait_wake_turn("blocked, gap or incomplete").await;
    assert!(
        blocked_wake
            .user_message
            .text
            .contains("agent_team_reply_worker")
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_blocked_implementer_keeps_stage_active_and_wakes_leader() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_BLOCKED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "blocked implementer").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    let implementer_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implementer");
    rig.wait_worker_count(2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(implementer.verdict, Some(AgentTeamVerdict::Blocked));
    let fix_wake = rig.wait_wake_turn("without a verified done verdict").await;
    assert!(
        fix_wake
            .user_message
            .text
            .contains("agent_team_reply_worker")
    );
    let run = rig
        .storage
        .get_agent_team_playbook_run(&run_id)
        .await
        .expect("run lookup")
        .expect("run");
    assert_eq!(run.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(run.current_stage_index, 2);
    assert_eq!(run.stages[2].status, AgentTeamPlaybookStageStatus::Active);
    assert_eq!(run.stages[3].status, AgentTeamPlaybookStageStatus::Pending);
    assert_eq!(rig.workers().await.len(), 2);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_merge_conflict_auto_rework_then_delivers() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha.clone(), RuntimeConfig::default()).await;
    rig.git.set_conflicts(1);

    let started = start_orchestrator_delivery(&rig, "conflict then deliver").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    let implementer_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implementer");
    rig.wait_worker_count(2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.current_stage_index == 3 && run.stages[3].worker_id.is_some()
        })
        .await;
    let reviewer_id = run.stages[3].worker_id.clone().expect("reviewer");
    rig.wait_worker_terminal(&reviewer_id).await;

    wait_worker_turns(&rig, &implementer_id, 2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Completed
        })
        .await;
    assert_eq!(run.current_stage_index, 4);
    assert_eq!(
        run.stages[4].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(run.stages[4].rework_count, 1);
    assert_eq!(rig.git.merges().len(), 2);
    let implementer_turns = rig
        .storage
        .list_agent_team_worker_turns(&implementer_id)
        .await
        .expect("implementer turns");
    assert!(
        implementer_turns[1]
            .user_message
            .text
            .contains("Merge conflict")
    );
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    let final_wake = rig.wait_wake_turn("completed all playbook stages").await;
    assert!(
        final_wake
            .user_message
            .text
            .contains("final delivery report")
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_plan_submission_writes_file_detects_conflicts_and_revises() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "plan submission").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;

    // Confirming without a submitted plan must be rejected with ValidationFailed.
    let blank_confirm = advance_playbook(&rig, &run_id, None).await;
    assert_eq!(blank_confirm.status, CommandStatus::Rejected);
    let error = blank_confirm.error.expect("validation error");
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(
        error.message.contains("agent_team_workflow_submit_plan"),
        "{}",
        error.message
    );

    // Overlapping write_scope directions produce diagnostics and write the plan file.
    let first = submit_plan(
        &rig,
        &run_id,
        Some("# Plan v1\n\nFirst revision."),
        vec![
            plan_direction("api", "Build the API", &["src/api"], &["true"]),
            plan_direction("api-ui", "Build the API UI", &["src/api/ui"], &["true"]),
        ],
    )
    .await;
    let first_artifact_id = first["artifact"]["artifact_id"]
        .as_str()
        .expect("artifact id")
        .to_owned();
    let run = rig
        .storage
        .get_agent_team_playbook_run(&run_id)
        .await
        .expect("run lookup")
        .expect("run");
    let plan_stage = &run.stages[1];
    assert_eq!(plan_stage.plan_directions.len(), 2);
    assert_eq!(plan_stage.plan_directions[0].direction, "api");
    assert_eq!(plan_stage.plan_directions[1].direction, "api-ui");
    assert_eq!(plan_stage.plan_scope_conflicts.len(), 1, "{plan_stage:?}");
    let conflict = &plan_stage.plan_scope_conflicts[0];
    assert!(
        conflict.contains("api") && conflict.contains("api-ui"),
        "{conflict}"
    );
    assert!(conflict.contains("src/api"), "{conflict}");
    let plan_path = rig
        ._dir
        .path()
        .join("agent-team-plans")
        .join(&rig.thread_id)
        .join(format!("{run_id}.md"));
    assert_eq!(
        first["artifact"]["path"].as_str(),
        Some(plan_path.to_string_lossy().as_ref())
    );
    assert_eq!(
        std::fs::read_to_string(&plan_path).expect("plan file written"),
        "# Plan v1\n\nFirst revision."
    );
    assert!(
        !rig._dir.path().join("repo").join(".braid").exists(),
        "managed plan must not pollute the project workspace"
    );

    // Re-submitting by artifact_id alone still validates the requested path before storing it.
    for escape_path in ["/etc/braid-plan-escape.md", "../../braid-plan-escape.md"] {
        let rejected = rig
            .handle
            .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
                thread_id: rig.thread_id.clone(),
                playbook_run_id: Some(run_id.clone()),
                artifact_id: Some(first_artifact_id.clone()),
                title: None,
                path: Some(escape_path.to_owned()),
                content: None,
                directions: Vec::new(),
            })
            .await;
        assert!(
            rejected.is_err(),
            "artifact_id-only submission with path `{escape_path}` must be rejected"
        );
    }
    let stored_artifact = rig
        .storage
        .list_thread_artifacts(&rig.thread_id)
        .await
        .expect("artifacts")
        .into_iter()
        .find(|artifact| artifact.artifact_id == first_artifact_id)
        .expect("plan artifact");
    assert_eq!(
        stored_artifact.path,
        plan_path.to_string_lossy().into_owned(),
        "rejected artifact_id-only edits must keep the managed plan path"
    );
    assert!(
        !std::path::Path::new("/etc/braid-plan-escape.md").exists(),
        "rejected absolute path must not create the escape target"
    );
    if let Some(parent) = rig._dir.path().parent() {
        assert!(
            !parent.join("braid-plan-escape.md").exists(),
            "rejected relative path must not create the escape target"
        );
    }

    // Escaping paths are rejected before writing anything outside the workspace.
    let escaped = rig
        .handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.clone()),
            artifact_id: None,
            title: Some("Escape".to_owned()),
            path: Some("../escape.md".to_owned()),
            content: Some("bad".to_owned()),
            directions: Vec::new(),
        })
        .await;
    assert!(escaped.is_err(), "escaping path must be rejected");
    assert!(!rig._dir.path().join("escape.md").exists());
    let absolute = rig
        .handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.clone()),
            artifact_id: None,
            title: Some("Absolute".to_owned()),
            path: Some("/tmp/braid-plan-escape.md".to_owned()),
            content: Some("bad".to_owned()),
            directions: Vec::new(),
        })
        .await;
    assert!(absolute.is_err(), "absolute path must be rejected");

    // A revision overwrites the same file and artifact and replaces the directions.
    let revised = submit_plan(
        &rig,
        &run_id,
        Some("# Plan v2\n\nSecond revision."),
        vec![
            plan_direction("api", "Build the API", &["src/api"], &["true"]),
            plan_direction("docs", "Update docs", &["docs"], &["true"]),
        ],
    )
    .await;
    let revised_artifact_id = revised["artifact"]["artifact_id"]
        .as_str()
        .expect("artifact id")
        .to_owned();
    assert_eq!(revised_artifact_id, first_artifact_id);
    let run = rig
        .storage
        .get_agent_team_playbook_run(&run_id)
        .await
        .expect("run lookup")
        .expect("run");
    assert_eq!(
        run.stages[1].plan_artifact_id.as_deref(),
        Some(first_artifact_id.as_str())
    );
    assert_eq!(run.stages[1].plan_directions.len(), 2);
    assert_eq!(run.stages[1].plan_directions[1].direction, "docs");
    assert!(run.stages[1].plan_scope_conflicts.is_empty());
    assert_eq!(
        std::fs::read_to_string(&plan_path).expect("plan file overwritten"),
        "# Plan v2\n\nSecond revision."
    );
    let artifacts = rig
        .storage
        .list_thread_artifacts(&rig.thread_id)
        .await
        .expect("artifacts");
    let plan_artifacts: Vec<_> = artifacts
        .iter()
        .filter(|artifact| artifact.kind == ThreadArtifactKind::Plan)
        .collect();
    assert_eq!(plan_artifacts.len(), 1, "{plan_artifacts:?}");
    assert_eq!(plan_artifacts[0].artifact_id, first_artifact_id);

    // After the plan is bound, confirming advances and fans out two implementers.
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    assert_eq!(advanced.run.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(advanced.run.current_stage_index, 2);
    assert_eq!(advanced.run.stages[2].worker_ids.len(), 2);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_directions_only_plan_generates_markdown_checklist() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "directions only").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;

    let empty = rig
        .handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.clone()),
            artifact_id: None,
            title: None,
            path: None,
            content: None,
            directions: Vec::new(),
        })
        .await;
    assert!(empty.is_err(), "empty plan submission must be rejected");

    let submitted = rig
        .handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.clone()),
            artifact_id: None,
            title: None,
            path: None,
            content: None,
            directions: vec![plan_direction(
                "api",
                "Build the API",
                &["src/api"],
                &["true"],
            )],
        })
        .await
        .expect("directions-only submission");
    assert_eq!(
        submitted["run"]["stages"][1]["plan_directions"]
            .as_array()
            .expect("directions")
            .len(),
        1
    );
    let artifact_path = submitted["artifact"]["path"]
        .as_str()
        .expect("artifact path")
        .to_owned();
    let plan_path = rig
        ._dir
        .path()
        .join("agent-team-plans")
        .join(&rig.thread_id)
        .join(format!("{run_id}.md"));
    assert_eq!(artifact_path, plan_path.to_string_lossy());
    let markdown = std::fs::read_to_string(&plan_path).expect("plan file written");
    assert!(
        markdown.contains("- [ ] **api**: Build the API"),
        "{markdown}"
    );
    assert!(markdown.contains("src/api"), "{markdown}");
    assert!(
        !rig._dir.path().join("repo").join(".braid").exists(),
        "managed plan must not pollute the project workspace"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_explicit_plan_path_stays_workspace_relative() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "explicit plan path").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;

    let submitted = rig
        .handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.clone()),
            artifact_id: None,
            title: Some("Explicit Plan".to_owned()),
            path: Some("docs/plan.md".to_owned()),
            content: Some("# Explicit Plan\n\nKept in the workspace.".to_owned()),
            directions: Vec::new(),
        })
        .await
        .expect("explicit path submission");
    assert_eq!(submitted["artifact"]["path"].as_str(), Some("docs/plan.md"));
    let workspace_plan = rig._dir.path().join("repo").join("docs").join("plan.md");
    assert_eq!(
        std::fs::read_to_string(&workspace_plan).expect("workspace plan file written"),
        "# Explicit Plan\n\nKept in the workspace."
    );
    assert!(
        !rig._dir
            .path()
            .join("agent-team-plans")
            .join(&rig.thread_id)
            .join(format!("{run_id}.md"))
            .exists(),
        "explicit workspace path must not create a managed plan file"
    );
    rig.handle.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn orchestrator_delivery_plan_submission_rejects_symlink_escapes() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "symlink plan escape").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;

    let repo = rig._dir.path().join("repo");
    let outside_dir = rig._dir.path().join("outside");
    std::fs::create_dir_all(&outside_dir).expect("outside dir");
    let linked_target = outside_dir.join("linked-outside.md");
    std::fs::write(&linked_target, "outside original\n").expect("write outside file");
    std::os::unix::fs::symlink(&outside_dir, repo.join("escape-dir")).expect("symlink escape dir");
    std::os::unix::fs::symlink(&linked_target, repo.join("plan-link.md"))
        .expect("symlink plan link");

    let through_dir = rig
        .handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.clone()),
            artifact_id: None,
            title: Some("Through dir".to_owned()),
            path: Some("escape-dir/plan.md".to_owned()),
            content: Some("escaped".to_owned()),
            directions: Vec::new(),
        })
        .await;
    assert!(
        through_dir.is_err(),
        "a symlinked workspace directory pointing outside must be rejected"
    );
    assert!(
        !outside_dir.join("plan.md").exists(),
        "symlink escape must not create a plan outside the workspace"
    );

    let through_file = rig
        .handle
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.clone()),
            artifact_id: None,
            title: Some("Through file".to_owned()),
            path: Some("plan-link.md".to_owned()),
            content: Some("escaped overwrite".to_owned()),
            directions: Vec::new(),
        })
        .await;
    assert!(
        through_file.is_err(),
        "a symlinked workspace file pointing outside must be rejected"
    );
    assert_eq!(
        std::fs::read_to_string(&linked_target).expect("read outside file"),
        "outside original\n",
        "symlink escape must not overwrite an outside file"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_fans_out_three_directions_end_to_end() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_CHANGES_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "three directions").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;

    let directions = vec![
        plan_direction(
            "auth-api",
            "Implement the auth API endpoints",
            &["src/auth"],
            &["true"],
        ),
        plan_direction(
            "billing-ui",
            "Implement the billing UI panel",
            &["src/billing"],
            &["true"],
        ),
        plan_direction(
            "docs",
            "Update the operator documentation",
            &["docs"],
            &["true"],
        ),
    ];
    let submitted = submit_plan(
        &rig,
        &run_id,
        Some("# Three Direction Plan\n\nSplit into three independent directions."),
        directions.clone(),
    )
    .await;
    let plan_artifact_id = submitted["artifact"]["artifact_id"]
        .as_str()
        .expect("plan artifact id")
        .to_owned();
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    assert_eq!(advanced.run.status, AgentTeamPlaybookRunStatus::Running);
    assert_eq!(advanced.run.current_stage_index, 2);
    assert_eq!(advanced.run.stages[2].worker_ids.len(), 3);

    rig.wait_worker_count(4).await;
    let implementers: Vec<_> = rig
        .workers()
        .await
        .into_iter()
        .filter(|worker| worker.stage_id.as_deref() == Some("implement"))
        .collect();
    assert_eq!(implementers.len(), 3);
    for direction in &directions {
        let implementer = implementers
            .iter()
            .find(|worker| worker.direction.as_deref() == Some(direction.direction.as_str()))
            .unwrap_or_else(|| panic!("missing implementer for {}", direction.direction));
        assert_eq!(implementer.agent_id.as_deref(), Some("implementer"));
        assert_eq!(implementer.task_packet.goal, direction.goal);
        assert_eq!(implementer.task_packet.write_scope, direction.write_scope);
        assert_eq!(
            implementer.task_packet.verify_commands,
            direction.verify_commands
        );
        assert_eq!(
            implementer.isolation_mode,
            AgentTeamIsolationMode::IsolatedWorktree
        );
        assert!(
            implementer
                .task_packet
                .artifact_refs
                .contains(&plan_artifact_id),
            "{:?}",
            implementer.task_packet.artifact_refs
        );
        let digest = implementer
            .task_packet
            .handoff_digest
            .as_deref()
            .expect("implementer handoff digest");
        assert!(
            digest.contains("Plan Artifact Content (Implementation Plan):")
                && digest.contains("Three Direction Plan"),
            "{digest}"
        );
        assert_eq!(
            implementer.playbook_run_id.as_deref(),
            Some(run_id.as_str())
        );
    }

    rig.wait_run(&run_id, |run| run.stages[3].worker_ids.len() == 3)
        .await;
    rig.wait_worker_count(7).await;
    let workers = rig.workers().await;
    let reviewers: Vec<_> = workers
        .iter()
        .filter(|worker| worker.stage_id.as_deref() == Some("review"))
        .cloned()
        .collect();
    assert_eq!(reviewers.len(), 3);
    for reviewer in &reviewers {
        let implementer = implementers
            .iter()
            .find(|implementer| {
                reviewer.task_packet.workspace_from_worker_id.as_deref()
                    == Some(implementer.worker_id.as_str())
            })
            .unwrap_or_else(|| panic!("reviewer without matching implementer: {reviewer:?}"));
        assert_eq!(reviewer.agent_id.as_deref(), Some("reviewer"));
        assert_eq!(reviewer.direction, implementer.direction);
        assert_eq!(
            reviewer.task_packet.workspace_from_worker_id.as_deref(),
            Some(implementer.worker_id.as_str())
        );
    }

    // Wait for the rework dispatch and targeted implementer completion.
    rig.wait_run(&run_id, |run| run.stages[3].rework_count == 1)
        .await;
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                let Ok(workers) = storage.list_agent_team_workers(&thread_id).await else {
                    return false;
                };
                workers
                    .iter()
                    .filter(|worker| worker.stage_id.as_deref() == Some("implement"))
                    .filter(|worker| {
                        worker.turn_count >= 2 && worker.status == AgentTeamWorkerStatus::Completed
                    })
                    .count()
                    == 1
            }
        })
        .await,
        "exactly one implementer should receive and finish the rework turn"
    );
    let after_rework = rig.workers().await;
    // The reviewer verdict may already be replaced by the re-review approval, so identify the
    // reworked implementer directly and check the other two stayed at one turn.
    let reworked: Vec<_> = after_rework
        .iter()
        .filter(|worker| worker.stage_id.as_deref() == Some("implement") && worker.turn_count >= 2)
        .collect();
    assert_eq!(reworked.len(), 1);
    let reworked_id = reworked[0].worker_id.clone();
    let reworked_direction = reworked[0].direction.clone();
    for implementer in &implementers {
        if implementer.worker_id == reworked_id {
            continue;
        }
        let current = worker_by_id(&rig, &implementer.worker_id).await;
        assert_eq!(
            current.turn_count, 1,
            "unrelated implementer must not be reworked"
        );
    }
    assert!(
        reviewers
            .iter()
            .any(|reviewer| reviewer.direction == reworked_direction)
    );

    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Completed
        })
        .await;
    assert!(run.completed_at.is_some());
    assert_eq!(run.current_stage_index, 4);
    assert_eq!(
        run.stages[2].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(
        run.stages[3].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(
        run.stages[4].status,
        AgentTeamPlaybookStageStatus::Completed
    );

    let reworked_worker = worker_by_id(&rig, &reworked_id).await;
    assert_eq!(reworked_worker.turn_count, 2);
    let rework_turns = rig
        .storage
        .list_agent_team_worker_turns(&reworked_id)
        .await
        .expect("rework turns");
    assert!(
        rework_turns[1]
            .user_message
            .text
            .contains("Review round 1 requested changes"),
        "{:?}",
        rework_turns[1].user_message.text
    );
    assert!(
        rework_turns[1]
            .user_message
            .text
            .contains("Found a blocking missing edge case"),
        "{:?}",
        rework_turns[1].user_message.text
    );
    assert_eq!(rig.git.merges().len(), 3);
    for implementer in &implementers {
        let current = worker_by_id(&rig, &implementer.worker_id).await;
        assert_eq!(
            current.worktree_merge_state,
            AgentTeamWorktreeMergeState::Merged,
            "implementer {} should be merged",
            implementer.worker_id
        );
    }
    let final_wake = rig.wait_wake_turn("completed all playbook stages").await;
    assert!(
        final_wake
            .user_message
            .text
            .contains("final delivery report")
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_respects_auto_merge_false_policy_and_merges_after_confirmation() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;
    let policy = rig
        .submit(
            "policy-manual-merge",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: None,
                auto_merge_if_clean: Some(false),
                review_rounds_limit: None,
                auto_feedback_to_lead: None,
            }),
        )
        .await;
    assert_eq!(policy.status, CommandStatus::Accepted);

    let started = start_orchestrator_delivery(&rig, "manual merge confirmation").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    let implementer_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implementer");
    rig.wait_worker_count(2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    rig.wait_worker_count(3).await;
    let workers = rig.workers().await;
    let reviewer = workers
        .iter()
        .find(|worker| worker.stage_id.as_deref() == Some("review"))
        .expect("reviewer");
    let reviewer_id = reviewer.worker_id.clone();
    rig.wait_worker_terminal(&reviewer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 4
        })
        .await;
    assert_eq!(
        run.stages[4].status,
        AgentTeamPlaybookStageStatus::WaitingGate
    );
    assert_eq!(rig.git.merges().len(), 0);
    let confirm_wake = rig.wait_wake_turn("explicit merge confirmation").await;
    assert!(
        confirm_wake
            .user_message
            .text
            .contains("agent_team_advance_playbook"),
        "{}",
        confirm_wake.user_message.text
    );
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );

    let confirmed = advance_playbook(&rig, &run_id, None).await;
    assert_eq!(
        confirmed.status,
        CommandStatus::Accepted,
        "{:?}",
        confirmed.error
    );
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Completed
        })
        .await;
    assert_eq!(run.current_stage_index, 4);
    assert_eq!(
        run.stages[4].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    assert_eq!(rig.git.merges().len(), 1);
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    let final_wake = rig.wait_wake_turn("completed all playbook stages").await;
    assert!(
        final_wake
            .user_message
            .text
            .contains("final delivery report")
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_deliver_merge_rejection_pauses_and_wakes_leader() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha, RuntimeConfig::default()).await;

    let started = start_orchestrator_delivery(&rig, "deliver merge rejection").await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    rig.wait_worker_terminal(&scout_id).await;
    rig.wait_run(&run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;

    rig.git.reject_next_merge(PortError::new(
        ErrorCode::DirtyWorktree,
        "target worktree is dirty or has an operation in progress",
    ));
    let advanced = advance_plan_confirm(&rig, &run_id).await;
    let implementer_id = advanced.run.stages[2]
        .worker_id
        .clone()
        .expect("implementer");
    rig.wait_worker_count(2).await;
    rig.wait_worker_terminal(&implementer_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.current_stage_index == 3 && run.stages[3].worker_id.is_some()
        })
        .await;
    let reviewer_id = run.stages[3].worker_id.clone().expect("reviewer");
    rig.wait_worker_terminal(&reviewer_id).await;

    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Paused
        })
        .await;
    assert!(run.completed_at.is_none());
    assert_eq!(run.current_stage_index, 4);
    assert_eq!(run.stages[4].status, AgentTeamPlaybookStageStatus::Active);
    assert_eq!(rig.git.merges().len(), 1);
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );

    let wake = rig.wait_wake_turn("dirty_worktree").await;
    let text = &wake.user_message.text;
    assert!(text.contains("dirty_worktree"), "{text}");
    assert!(
        text.contains("target worktree is dirty or has an operation in progress"),
        "{text}"
    );
    assert!(
        text.contains("uncommitted changes") && text.contains("retry delivery/merge"),
        "{text}"
    );

    // A paused deliver stage cannot be advanced or completed without a retry or an explicit skip.
    let blocked_advance = advance_playbook(&rig, &run_id, None).await;
    assert_eq!(blocked_advance.status, CommandStatus::Rejected);
    let error = blocked_advance.error.expect("invalid-state error");
    assert_eq!(error.code, ErrorCode::InvalidState);
    let paused = rig
        .storage
        .get_agent_team_playbook_run(&run_id)
        .await
        .expect("run lookup")
        .expect("run");
    assert_eq!(paused.status, AgentTeamPlaybookRunStatus::Paused);
    assert_eq!(paused.current_stage_index, 4);
    assert_eq!(
        paused.stages[4].status,
        AgentTeamPlaybookStageStatus::Active
    );

    // Retrying the pending merge succeeds and resumes the paused deliver stage to completion.
    let retry = rig
        .submit(
            "retry-deliver-merge",
            Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                thread_id: rig.thread_id.clone(),
                worker_id: implementer_id.clone(),
            }),
        )
        .await;
    assert_eq!(retry.status, CommandStatus::Accepted, "{:?}", retry.error);
    let completed = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Completed
        })
        .await;
    assert_eq!(
        completed.stages[4].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    let implementer = worker_by_id(&rig, &implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    let final_wake = rig.wait_wake_turn("completed all playbook stages").await;
    assert!(
        final_wake
            .user_message
            .text
            .contains("completed all playbook stages"),
        "{}",
        final_wake.user_message.text
    );
    rig.handle.shutdown().await;
}
