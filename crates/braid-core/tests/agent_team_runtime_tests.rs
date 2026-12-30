//! Runtime integration tests for Agent Team child runs (U3).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, NormalizedAgentEvent, PortError, ProviderAdapter,
    ProviderRegistry, WorktreeCheckout, WorktreeFinishOutcome, WorktreeFinishRequest,
    WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeReopenOutcome, WorktreeReopenRequest,
    WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::agent_team::{
    AgentTeamAgentUpsertInput, AgentTeamIsolationMode, AgentTeamPermissionPolicy,
    AgentTeamPlaybookRun, AgentTeamPlaybookRunStatus, AgentTeamTaskPacket, AgentTeamTriggerSource,
    AgentTeamVerdict, AgentTeamWorkerDecisionStatus, AgentTeamWorkerEventKind,
    AgentTeamWorkerItemKind, AgentTeamWorkerStatus, AgentTeamWorkerSummary,
    AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::ThreadTeamMode;
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    DeliveryIntent, DirectedWakeSource, DispatchMode, InteractionMode, PermissionMode, ServerEvent,
    ThreadStatus, ToolCallStatus, TurnOrigin, TurnStatus, UserMessage,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    AgentTeamAgentListParams, AgentTeamAgentUpsertParams, AgentTeamPolicyUpdateParams,
    AgentTeamWorkerCancelParams, AgentTeamWorkerFollowupParams, AgentTeamWorkerHandoffParams,
    AgentTeamWorkerHistoryParams, AgentTeamWorkerHistoryResult, AgentTeamWorkerRetryParams,
    AgentTeamWorkerSpawnParams, AgentTeamWorkerSpawnResult, AgentTeamWorkerSpawnTarget,
    AgentTeamWorkerSteerParams, AgentTeamWorktreeDiscardParams, AgentTeamWorktreeMergeParams,
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadCreateParams,
    ThreadPromoteToOrchestratorParams, ThreadPromoteToOrchestratorResult, ThreadSetTeamModeParams,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast;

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
    for _ in 0..800 {
        if predicate().await {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn provider() -> Arc<MockProvider> {
    Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()))
}

fn named_provider(id: &'static str) -> Arc<MockProvider> {
    Arc::new(MockProvider::new(id, ProviderCapabilities::default()))
}

struct MemoryGit {
    root: PathBuf,
}

#[async_trait]
impl GitWorkspacePort for MemoryGit {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError> {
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
        Ok(CheckpointRestoreOutcome::default())
    }

    async fn delete_checkpoint(&self, _request: CheckpointDeletion) -> Result<(), PortError> {
        Ok(())
    }
}

struct Rig {
    _dir: TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    thread_id: String,
}

impl Rig {
    async fn new(dir: TempDir, providers: Vec<Arc<MockProvider>>) -> Self {
        Self::with_config(dir, providers, RuntimeConfig::default()).await
    }

    async fn with_config(
        dir: TempDir,
        providers: Vec<Arc<MockProvider>>,
        config: RuntimeConfig,
    ) -> Self {
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(providers.clone()));
        let ports = RuntimePorts {
            git: Arc::new(MemoryGit {
                root: dir.path().join("worktrees"),
            }),
            ..RuntimePorts::default()
        };
        let handle = Runtime::spawn_with_ports(storage.clone(), registry, blobs, config, ports)
            .await
            .expect("runtime should spawn");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).expect("project root");
        let project_id = storage
            .create_project(
                "Agent Team Runtime",
                root.to_str().expect("root path"),
                "main",
            )
            .await
            .expect("project should be created")
            .project_id;
        let provider_id = providers
            .first()
            .map(|provider| provider.provider_id().to_owned())
            .unwrap_or_else(|| "alpha".to_owned());
        let response = handle
            .submit(envelope(
                "cmd-thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: project_id.clone(),
                    title: "Agent Team Parent".to_owned(),
                    provider: provider_id,
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            ))
            .await
            .expect("thread create should succeed");
        assert_eq!(response.status, CommandStatus::Accepted);
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread_id")
            .to_owned();
        let disable_feedback = handle
            .submit(envelope(
                "cmd-policy-default-feedback",
                Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                    max_concurrency: None,
                    auto_merge_if_clean: None,
                    review_rounds_limit: None,
                    auto_feedback_to_lead: Some(false),
                }),
            ))
            .await
            .expect("default feedback policy should submit");
        assert_eq!(disable_feedback.status, CommandStatus::Accepted);
        Self {
            _dir: dir,
            storage,
            handle,
            thread_id,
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
            .expect("command should be answered")
    }

    async fn submit_with_caller(
        &self,
        command_id: &str,
        command: Command,
        caller_worker_id: Option<&str>,
    ) -> braid_protocol::rpc::CommandResponse {
        self.handle
            .submit_with_caller(
                envelope(command_id, command),
                caller_worker_id.map(str::to_owned),
            )
            .await
            .expect("command should be answered")
    }

    async fn set_max_concurrency(&self, max_concurrency: u32) {
        let response = self
            .submit(
                "cmd-policy",
                Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                    max_concurrency: Some(max_concurrency),
                    auto_merge_if_clean: None,
                    review_rounds_limit: None,
                    auto_feedback_to_lead: None,
                }),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
    }
}

fn target(
    agent_id: Option<&str>,
    provider_id: Option<&str>,
    model: Option<&str>,
    permission: Option<AgentTeamPermissionPolicy>,
    goal: &str,
) -> AgentTeamWorkerSpawnTarget {
    AgentTeamWorkerSpawnTarget {
        agent_id: agent_id.map(str::to_owned),
        provider: provider_id.map(str::to_owned),
        model: model.map(str::to_owned),
        reasoning_effort: None,
        permission_policy: permission,
        isolation_mode: None,
        title: None,
        auto_feedback: None,
        direction: None,
        stage_id: None,
        task_packet: AgentTeamTaskPacket {
            goal: goal.to_owned(),
            read_scope: vec!["crates/braid-core".to_owned()],
            write_scope: Vec::new(),
            anchor_refs: Vec::new(),
            verify_commands: Vec::new(),
            expected_verdict: Some("done".to_owned()),
            ..AgentTeamTaskPacket::default()
        },
    }
}

fn spawn_params(
    thread_id: &str,
    targets: Vec<AgentTeamWorkerSpawnTarget>,
) -> AgentTeamWorkerSpawnParams {
    AgentTeamWorkerSpawnParams {
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        trigger_source: AgentTeamTriggerSource::LeadMcp,
        permission_mode: None,
        targets,
    }
}

fn spawn_command(thread_id: &str, targets: Vec<AgentTeamWorkerSpawnTarget>) -> Command {
    Command::AgentTeamWorkerSpawn(spawn_params(thread_id, targets))
}

fn spawn_result(response: &braid_protocol::rpc::CommandResponse) -> AgentTeamWorkerSpawnResult {
    serde_json::from_value(response.data.clone()).expect("spawn result")
}

fn gated_script() -> MockTurnScript {
    MockTurnScript {
        gate_start: true,
        ..Default::default()
    }
}

fn report_script(report: &str) -> MockTurnScript {
    MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: report.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    }
}

fn complete_report(verdict: &str, summary: &str) -> String {
    format!(
        "**Status**: {verdict}\n**Summary**: {summary}\n**Evidence**: \
         `cargo test -p braid-core --test agent_team_runtime_tests` passed at \
         crates/braid-core/tests/agent_team_runtime_tests.rs:2300\n\
         **Open items**: none\n\nVERDICT: {verdict}"
    )
}

fn approval_decision(outcome: ApprovalOutcome) -> ApprovalDecision {
    ApprovalDecision {
        outcome,
        modified_input: None,
        answer: None,
        answers: None,
        answers_grouped: None,
    }
}

async fn recv_matching_event(
    rx: &mut broadcast::Receiver<braid_protocol::rpc::EventEnvelope>,
    predicate: impl Fn(&ServerEvent) -> bool,
) -> ServerEvent {
    for _ in 0..300 {
        if let Ok(Ok(envelope)) = tokio::time::timeout(Duration::from_millis(20), rx.recv()).await
            && predicate(&envelope.event)
        {
            return envelope.event;
        }
    }
    panic!("expected event was not broadcast before timeout");
}

async fn seed_orchestrator_full_access_thread(rig: &Rig) {
    let mode = rig
        .submit(
            "seed-orchestrator-mode",
            Command::ThreadSetTeamMode(ThreadSetTeamModeParams {
                thread_id: rig.thread_id.clone(),
                mode: ThreadTeamMode::Orchestrator,
            }),
        )
        .await;
    assert_eq!(mode.status, CommandStatus::Accepted, "{mode:?}");
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET permission_mode = 'full_access' WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("set thread full access");
    rig.storage
        .insert_agent_team_playbook_run(&AgentTeamPlaybookRun {
            playbook_run_id: "prun-active-orchestrator-test".to_owned(),
            thread_id: rig.thread_id.clone(),
            playbook_id: "orchestrator-delivery".to_owned(),
            status: AgentTeamPlaybookRunStatus::Running,
            current_stage_index: 0,
            stages: Vec::new(),
            review_round: 0,
            review_rounds_limit: 2,
            started_at: 1,
            updated_at: 1,
            completed_at: None,
        })
        .await
        .expect("seed active orchestrator run");
}

async fn submit_main_message(rig: &Rig, command_id: &str, text: &str) -> String {
    let response = rig
        .submit(
            command_id,
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: text.to_owned(),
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
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    response.data["turn_id"]
        .as_str()
        .expect("main turn id")
        .to_owned()
}

fn approval_request_event(
    request_id: &str,
    kind: ApprovalKind,
    tool_name: Option<&str>,
    payload: serde_json::Value,
) -> NormalizedAgentEvent {
    NormalizedAgentEvent::ApprovalRequested {
        request_id: request_id.to_owned(),
        kind,
        request: ApprovalRequest {
            tool_name: tool_name.map(str::to_owned),
            command: None,
            payload,
        },
    }
}

#[tokio::test]
async fn concurrent_heterogeneous_providers_use_independent_sessions_and_leaf_env() {
    let alpha = provider();
    let beta = named_provider("beta");
    alpha.queue_turn(gated_script());
    beta.queue_turn(gated_script());
    let rig = Rig::new(
        tempfile::tempdir().expect("tempdir"),
        vec![alpha.clone(), beta.clone()],
    )
    .await;

    // The parent runs on alpha, so the built-in heterogeneous reviewer must choose beta.
    let response = rig
        .submit(
            "spawn-hetero",
            spawn_command(
                &rig.thread_id,
                vec![
                    target(Some("reviewer"), None, None, None, "review changes"),
                    target(Some("scout"), None, None, None, "map codebase"),
                ],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let runs = spawn_result(&response).workers;
    assert_eq!(runs.len(), 2);
    assert_ne!(
        runs[0].short_id, runs[1].short_id,
        "workers spawned in one command must not share their short id"
    );
    for run in &runs {
        assert_eq!(
            run.short_id,
            braid_core::storage::agent_team::short_id_from_worker_id(&run.worker_id)
        );
        assert_eq!(run.short_id.len(), 8);
    }
    assert_eq!(runs[0].provider, "beta");
    assert_eq!(runs[1].provider, "alpha");
    assert_eq!(runs[0].status, AgentTeamWorkerStatus::Preparing);
    assert_eq!(runs[1].status, AgentTeamWorkerStatus::Preparing);

    alpha.release_start();
    beta.release_start();
    let worker_ids: Vec<String> = runs.iter().map(|run| run.worker_id.clone()).collect();
    let finished = rig
        .handle
        .wait_agent_team_workers(&rig.thread_id, &worker_ids, Duration::from_secs(5))
        .await
        .expect("runs should finish");
    assert!(
        finished
            .iter()
            .all(|run| run.status == AgentTeamWorkerStatus::Completed)
    );
    assert_ne!(
        finished[0].provider_session_id,
        finished[1].provider_session_id
    );
    assert!(finished[0].provider_session_id.is_some());
    assert!(finished[1].provider_session_id.is_some());

    let beta_context = beta
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == runs[0].worker_id)
        .expect("beta worker context");
    let alpha_context = alpha
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == runs[1].worker_id)
        .expect("alpha worker context");
    for context in [&beta_context, &alpha_context] {
        assert!(context.agent_team_leaf);
        assert_eq!(context.permission_mode, PermissionMode::Supervised);
        assert_eq!(context.interaction_mode, InteractionMode::Normal);
        assert!(
            context
                .session_instructions
                .as_deref()
                .is_some_and(|instructions| instructions.contains("[Braid Host Guardrails]"))
        );
        assert!(
            context
                .env
                .contains(&("BRAID_AGENT_TEAM_LEAF".to_owned(), "1".to_owned()))
        );
        assert!(!context.env.iter().any(|(key, _)| key == "BRAID_TOKEN"));
        assert!(!context.env.iter().any(|(key, _)| key == "BRAID_HOST_URL"));
    }
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn concurrency_cap_queues_fifo_and_cancel_promotes_next() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    rig.set_max_concurrency(1).await;

    let response = rig
        .submit(
            "spawn-fifo",
            spawn_command(
                &rig.thread_id,
                vec![
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "one",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "two",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "three",
                    ),
                ],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let runs = spawn_result(&response).workers;
    assert_eq!(runs[0].status, AgentTeamWorkerStatus::Preparing);
    assert_eq!(runs[1].status, AgentTeamWorkerStatus::Queued);
    assert_eq!(runs[2].status, AgentTeamWorkerStatus::Queued);

    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.contexts().is_empty() }
        })
        .await
    );
    let steer = rig
        .submit(
            "steer-one",
            Command::AgentTeamWorkerSteer(AgentTeamWorkerSteerParams {
                thread_id: rig.thread_id.clone(),
                worker_id: runs[0].worker_id.clone(),
                text: "focus on the scheduler".to_owned(),
            }),
        )
        .await;
    assert_eq!(steer.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move {
                alpha
                    .steer_inputs()
                    .iter()
                    .any(|input| input.text == "focus on the scheduler")
            }
        })
        .await
    );

    let cancel_first = rig
        .submit(
            "cancel-one",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: runs[0].worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancel_first.status, CommandStatus::Accepted);

    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 2 }
        })
        .await,
        "cancelling the active run must start the oldest queued run"
    );
    let second = rig
        .storage
        .get_agent_team_worker(&runs[1].worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert!(matches!(
        second.status,
        AgentTeamWorkerStatus::Preparing | AgentTeamWorkerStatus::Running
    ));
    let third = rig
        .storage
        .get_agent_team_worker(&runs[2].worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(third.status, AgentTeamWorkerStatus::Queued);

    let cancel_second = rig
        .submit(
            "cancel-two",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: runs[1].worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancel_second.status, CommandStatus::Accepted);
    let completed = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            &[runs[2].worker_id.clone()],
            Duration::from_secs(5),
        )
        .await
        .expect("third run completes");
    assert_eq!(completed[0].status, AgentTeamWorkerStatus::Completed);

    let started_turn_ids: Vec<String> = alpha
        .contexts()
        .into_iter()
        .map(|context| context.turn_id)
        .collect();
    assert_eq!(
        started_turn_ids,
        vec![
            runs[0].worker_id.clone(),
            runs[1].worker_id.clone(),
            runs[2].worker_id.clone()
        ]
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn read_only_guardrail_auto_denies_write_approval_without_persisting_it() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![braid_core::ports::NormalizedAgentEvent::ApprovalRequested {
            request_id: "req-write".to_owned(),
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest {
                tool_name: Some("Bash".to_owned()),
                command: Some("rm -rf /tmp/blocked".to_owned()),
                payload: json!({"command": "rm -rf /tmp/blocked"}),
            },
        }],
        await_approval: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let mut rx = rig.handle.events();
    let response = rig
        .submit(
            "spawn-guardrail",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "inspect and clean",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("guardrail run finishes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);

    let decisions = alpha.approval_decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, ApprovalOutcome::Denied);
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    assert!(
        pending.is_empty(),
        "guardrail denials must not wait for a human"
    );
    let agent_team_approval_count = rig
        .storage
        .read_string_column(&format!(
            "SELECT approval_id FROM proj_approvals WHERE agent_team_worker_id = '{}'",
            run.worker_id
        ))
        .await
        .expect("approval query");
    assert!(agent_team_approval_count.is_empty());
    let (items, _) = rig
        .storage
        .list_agent_team_worker_items(&run.worker_id, 0, 100)
        .await
        .expect("history");
    assert!(
        items
            .iter()
            .any(|item| item.kind == AgentTeamWorkerItemKind::GuardrailBlocked)
    );
    let event = recv_matching_event(&mut rx, |event| {
        matches!(
            event,
            ServerEvent::AgentTeamGuardrailBlocked { worker_id, .. } if worker_id == &run.worker_id
        )
    })
    .await;
    assert!(matches!(
        event,
        ServerEvent::AgentTeamGuardrailBlocked { .. }
    ));

    let context = alpha.contexts().remove(0);
    assert_eq!(context.permission_mode, PermissionMode::Supervised);
    assert!(context.agent_team_leaf);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn role_runs_inherit_session_permission_mode() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(MockTurnScript::default());

    let response = rig
        .submit(
            "spawn-full-access-agent",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: rig.thread_id.clone(),
                parent_turn_id: None,
                trigger_source: AgentTeamTriggerSource::UserMention,
                permission_mode: Some(PermissionMode::FullAccess),
                targets: vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "inspect without approval prompts",
                )],
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    assert_eq!(
        run.permission_policy,
        AgentTeamPermissionPolicy::FullAccess,
        "scout inherits full_access from a full-access session"
    );
    let stored_thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(stored_thread.permission_mode, PermissionMode::FullAccess);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("full-access agent run finishes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);

    let contexts = alpha.contexts();
    let context = contexts
        .iter()
        .find(|context| context.turn_id == run.worker_id)
        .expect("full-access worker context");
    assert_eq!(context.permission_mode, PermissionMode::FullAccess);
    assert!(context.agent_team_leaf);

    alpha.queue_turn(MockTurnScript::default());
    let response = rig
        .submit(
            "spawn-full-access-reviewer",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: rig.thread_id.clone(),
                parent_turn_id: None,
                trigger_source: AgentTeamTriggerSource::UserMention,
                permission_mode: Some(PermissionMode::FullAccess),
                targets: vec![target(
                    Some("reviewer"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "review without approval prompts",
                )],
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let reviewer = spawn_result(&response).workers.remove(0);
    assert_eq!(
        reviewer.permission_policy,
        AgentTeamPermissionPolicy::FullAccess,
        "reviewer inherits full_access from a full-access session"
    );
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&reviewer.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("full-access reviewer run finishes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
    let contexts = alpha.contexts();
    let reviewer_context = contexts
        .iter()
        .find(|context| context.turn_id == reviewer.worker_id)
        .expect("full-access reviewer context");
    assert_eq!(reviewer_context.permission_mode, PermissionMode::FullAccess);

    alpha.queue_turn(MockTurnScript::default());
    let response = rig
        .submit(
            "spawn-accept-edits-agent",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: rig.thread_id.clone(),
                parent_turn_id: None,
                trigger_source: AgentTeamTriggerSource::UserMention,
                permission_mode: Some(PermissionMode::AutoAcceptEdits),
                targets: vec![target(
                    Some("implementer"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "edit inside an isolated worktree",
                )],
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    assert_eq!(
        run.permission_policy,
        AgentTeamPermissionPolicy::IsolatedWrite
    );
    assert_eq!(run.isolation_mode, AgentTeamIsolationMode::IsolatedWorktree);
    let stored_thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(
        stored_thread.permission_mode,
        PermissionMode::AutoAcceptEdits
    );
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("accept-edits agent run finishes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
    let contexts = alpha.contexts();
    let context = contexts
        .iter()
        .find(|context| context.turn_id == run.worker_id)
        .expect("accept-edits worker context");
    assert_eq!(context.permission_mode, PermissionMode::AutoAcceptEdits);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn normal_child_approval_round_trips_to_provider() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![braid_core::ports::NormalizedAgentEvent::ApprovalRequested {
            request_id: "req-normal".to_owned(),
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest {
                tool_name: Some("Bash".to_owned()),
                command: Some("ls".to_owned()),
                payload: json!({"command": "ls"}),
            },
        }],
        await_approval: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-normal-approval",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("implementer"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "run verification",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);

    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                !storage
                    .list_pending_approvals(&thread_id)
                    .await
                    .unwrap_or_default()
                    .is_empty()
            }
        })
        .await
    );
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].agent_team_worker_id.as_deref(),
        Some(run.worker_id.as_str())
    );
    let waiting = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(waiting.status, AgentTeamWorkerStatus::WaitingApproval);

    let responded = rig
        .submit(
            "approve-normal",
            Command::ApprovalRespond {
                thread_id: rig.thread_id.clone(),
                approval_id: pending[0].approval_id.clone(),
                decision: approval_decision(ApprovalOutcome::Approved),
                client_id: Some("test-client".to_owned()),
            },
        )
        .await;
    assert_eq!(responded.status, CommandStatus::Accepted);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("approved run finishes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
    let decisions = alpha.approval_decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, ApprovalOutcome::Approved);
    let approval = rig
        .storage
        .get_approval(&pending[0].approval_id)
        .await
        .expect("approval lookup")
        .expect("approval");
    assert_eq!(approval.status, ApprovalStatus::Approved);
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.thread_id), 0, i64::MAX)
        .await
        .expect("events");
    assert!(events.iter().any(|entry| matches!(
        &entry.event,
        ServerEvent::AgentTeamWorkerUpdated { worker } if worker.worker_id == finished[0].worker_id && worker.status == AgentTeamWorkerStatus::Completed
    )));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn followup_retry_switches_tool_and_handoff_quotes_result_to_lead() {
    let alpha = provider();
    let beta = named_provider("beta");
    alpha.queue_turn(MockTurnScript {
        events: vec![braid_core::ports::NormalizedAgentEvent::TextDelta {
            text: "scout finding".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        events: vec![braid_core::ports::NormalizedAgentEvent::TextDelta {
            text: "followup answer".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    });
    beta.queue_turn(MockTurnScript {
        events: vec![braid_core::ports::NormalizedAgentEvent::TextDelta {
            text: "beta retry".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    });
    let rig = Rig::new(
        tempfile::tempdir().expect("tempdir"),
        vec![alpha.clone(), beta.clone()],
    )
    .await;
    let response = rig
        .submit(
            "spawn-followup",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("alpha-m"),
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                    "inspect code",
                )],
            ),
        )
        .await;
    let run = spawn_result(&response).workers.remove(0);
    let completed = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("initial run completes");
    assert_eq!(
        completed[0].result_summary.as_deref(),
        Some("scout finding")
    );
    let first_session = completed[0].provider_session_id.clone();
    assert!(first_session.is_some());

    let followup = rig
        .submit(
            "followup-run",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                text: "please continue".to_owned(),
            }),
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Accepted);
    let followup_done = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("followup completes");
    assert_eq!(
        followup_done[0].result_summary.as_deref(),
        Some("followup answer")
    );
    let alpha_contexts = alpha.contexts();
    assert_eq!(alpha_contexts.len(), 2);
    assert_eq!(alpha_contexts[1].provider_session_id, first_session);
    assert_eq!(alpha_contexts[1].user_message.text, "please continue");

    let history = rig
        .submit(
            "history-run",
            Command::AgentTeamWorkerHistory(AgentTeamWorkerHistoryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                after_sequence: 0,
                limit: Some(100),
            }),
        )
        .await;
    assert_eq!(history.status, CommandStatus::Accepted);
    let history: AgentTeamWorkerHistoryResult =
        serde_json::from_value(history.data).expect("history result");
    assert!(
        history
            .items
            .iter()
            .any(|item| item.kind == AgentTeamWorkerItemKind::UserFollowup
                && item.text == "please continue")
    );

    let handoff = rig
        .submit(
            "handoff-run",
            Command::AgentTeamWorkerHandoff(AgentTeamWorkerHandoffParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                note: Some("ready for lead".to_owned()),
            }),
        )
        .await;
    assert_eq!(handoff.status, CommandStatus::Accepted);
    assert_eq!(handoff.data["summarized_to_lead"], json!(true));
    let handed = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert!(handed.summarized_to_lead);
    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    assert_eq!(turns.len(), 1);
    assert!(turns[0].user_message.text.contains("> followup answer"));
    assert!(turns[0].user_message.text.contains("ready for lead"));

    let retry = rig
        .submit(
            "retry-run",
            Command::AgentTeamWorkerRetry(AgentTeamWorkerRetryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                provider: Some("beta".to_owned()),
                model: Some("beta-m".to_owned()),
                reasoning_effort: Some("high".to_owned()),
            }),
        )
        .await;
    assert_eq!(retry.status, CommandStatus::Accepted);
    let retried = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("retry completes");
    assert_eq!(retried[0].provider, "beta");
    assert_eq!(retried[0].model, "beta-m");
    assert_eq!(retried[0].reasoning_effort.as_deref(), Some("high"));
    assert_eq!(retried[0].task_packet.goal, "inspect code");
    assert_eq!(retried[0].result_summary.as_deref(), Some("beta retry"));
    let beta_context = beta.contexts().remove(0);
    assert_eq!(beta_context.turn_id, run.worker_id);
    assert_eq!(beta_context.provider_session_id, None);
    assert_eq!(beta_context.model, "beta-m");
    assert_eq!(beta_context.reasoning_effort.as_deref(), Some("high"));
    assert!(beta_context.agent_team_leaf);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn review_rounds_limit_rejects_third_reviewer_with_review_budget_exhausted() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let updated = rig
        .submit(
            "set-review-limit",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: None,
                auto_merge_if_clean: None,
                review_rounds_limit: Some(2),
                auto_feedback_to_lead: None,
            }),
        )
        .await;
    assert_eq!(updated.status, CommandStatus::Accepted);

    let first = rig
        .submit(
            "spawn-reviewer-1",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("reviewer"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "round one",
                )],
            ),
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    let first_run = spawn_result(&first).workers.remove(0);
    assert_eq!(first_run.review_round, 1);
    let second = rig
        .submit(
            "spawn-reviewer-2",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("reviewer"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "round two",
                )],
            ),
        )
        .await;
    assert_eq!(second.status, CommandStatus::Accepted);
    let second_run = spawn_result(&second).workers.remove(0);
    assert_eq!(second_run.review_round, 2);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            &[first_run.worker_id.clone(), second_run.worker_id.clone()],
            Duration::from_secs(5),
        )
        .await
        .expect("review rounds complete");
    assert!(
        finished
            .iter()
            .all(|run| run.status == AgentTeamWorkerStatus::Completed)
    );

    let third = rig
        .submit(
            "spawn-reviewer-3",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("reviewer"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "round three",
                )],
            ),
        )
        .await;
    assert_eq!(third.status, CommandStatus::Rejected);
    let error = third.error.expect("rejection error");
    assert_eq!(error.code, ErrorCode::QuotaExceeded);
    assert!(
        error.message.contains("review_budget_exhausted"),
        "error message should name the budget: {}",
        error.message
    );
    let runs = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("runs");
    assert_eq!(runs.len(), 2);
    let review_rounds_used = rig
        .storage
        .get_thread_agent_team_review_rounds_used(&rig.thread_id)
        .await
        .expect("review rounds used");
    assert_eq!(review_rounds_used, 2);
    let policy = rig.storage.get_agent_team_policy().await.expect("policy");
    assert_eq!(policy.review_rounds_limit, 2);
    rig.handle.shutdown().await;
}

fn seeded_run(
    worker_id: &str,
    thread_id: &str,
    workspace_id: &str,
    status: AgentTeamWorkerStatus,
) -> AgentTeamWorkerSummary {
    AgentTeamWorkerSummary {
        worker_id: worker_id.to_owned(),
        short_id: braid_core::storage::agent_team::short_id_from_worker_id(worker_id),
        parent_thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        trigger_source: AgentTeamTriggerSource::LeadMcp,
        agent_id: Some("scout".to_owned()),
        title: "Seeded".to_owned(),
        provider: "alpha".to_owned(),
        provider_session_id: Some("sess-keep".to_owned()),
        model: "m".to_owned(),
        reasoning_effort: None,
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        isolation_mode: AgentTeamIsolationMode::SharedRead,
        workspace_id: workspace_id.to_owned(),
        worktree_branch: None,
        worktree_merge_state: AgentTeamWorktreeMergeState::None,
        merge_conflict: None,
        task_packet: AgentTeamTaskPacket {
            goal: "seeded".to_owned(),
            ..Default::default()
        },
        status,
        verdict: None,
        reported_verdict: None,
        result_summary: None,
        error_code: None,
        error_message: None,
        usage: None,
        total_usage: None,
        changed_files: Vec::new(),
        verification_results: Vec::new(),
        tool_execution: Default::default(),
        routing_note: None,
        review_round: 0,
        summarized_to_lead: false,
        consumed_by_wait: false,
        item_count: 0,
        turn_count: 0,
        last_sequence: 0,
        created_at: 100,
        started_at: None,
        finished_at: None,
        parent_worker_id: None,
        depth: 0,
        auto_feedback: false,
        playbook_run_id: None,
        direction: None,
        stage_id: None,
        latest_progress: None,
        latest_progress_percent: None,
        progress_updated_at: None,
        pending_decision: None,
    }
}

#[tokio::test]
async fn startup_reconcile_archive_cascade_and_wait_agent_team_workers() {
    // Startup reconciliation syncs active child runs and cancels their pending approvals.
    let reconcile_dir = tempfile::tempdir().expect("tempdir");
    let storage = open_storage(reconcile_dir.path()).await;
    let root = reconcile_dir.path().join("repo");
    std::fs::create_dir_all(&root).expect("root");
    let project_id = storage
        .create_project("Reconcile", root.to_str().expect("root"), "main")
        .await
        .expect("project")
        .project_id;
    let workspace_id = storage
        .list_workspaces(&project_id)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.kind == braid_protocol::domain::WorkspaceKind::Main)
        .expect("main workspace")
        .workspace_id;
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at) \
             VALUES ('reconcile-thread', '{}', '{}', 'seed', 'idle', 'alpha', 'm', \
              'supervised', 'normal', 100)",
            project_id, workspace_id
        ))
        .await
        .expect("seed thread");
    let active = seeded_run(
        "run-active",
        "reconcile-thread",
        &workspace_id,
        AgentTeamWorkerStatus::Running,
    );
    let archived_thread_seed = storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at, archived_at) \
             VALUES ('archived-reconcile-thread', '{}', '{}', 'archived seed', 'idle', 'alpha', 'm', \
              'supervised', 'normal', 100, 100)",
            project_id, workspace_id
        ))
        .await;
    archived_thread_seed.expect("seed archived thread");
    let queued = seeded_run(
        "run-queued",
        "reconcile-thread",
        &workspace_id,
        AgentTeamWorkerStatus::Queued,
    );
    let archived_queued = seeded_run(
        "run-archived-queued",
        "archived-reconcile-thread",
        &workspace_id,
        AgentTeamWorkerStatus::Queued,
    );
    storage
        .insert_agent_team_worker(&active)
        .await
        .expect("active run");
    storage
        .insert_agent_team_worker(&queued)
        .await
        .expect("queued run");
    storage
        .insert_agent_team_worker(&archived_queued)
        .await
        .expect("archived queued run");
    storage
        .execute_write(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, agent_team_worker_id, kind, status, request_json, created_at) \
             VALUES ('run-active:req', 'reconcile-thread', 'run-active', 'run-active', \
             'tool_approval', 'pending', '{}', 100)",
        )
        .await
        .expect("seed approval");
    let reconcile_alpha = provider();
    reconcile_alpha.queue_turn(MockTurnScript::default());
    let reconcile_registry: Arc<dyn ProviderRegistry> =
        Arc::new(MockRegistry::new(vec![reconcile_alpha.clone()]));
    let reconcile_handle = Runtime::spawn(
        storage.clone(),
        reconcile_registry,
        BlobStore::new(reconcile_dir.path().join("blobs")),
        RuntimeConfig::default(),
    )
    .await
    .expect("reconcile runtime should spawn");
    let report = reconcile_handle
        .reconcile_and_resume()
        .await
        .expect("reconcile and resume");
    assert!(report.approvals_cancelled >= 1);
    let reconciled = storage
        .get_agent_team_worker("run-active")
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(reconciled.status, AgentTeamWorkerStatus::Interrupted);
    assert_eq!(
        reconciled.provider_session_id.as_deref(),
        Some("sess-keep"),
        "reconcile must preserve the resumable provider session"
    );
    assert!(reconciled.finished_at.is_some());
    let scheduled = reconcile_handle
        .wait_agent_team_workers(
            "reconcile-thread",
            &["run-queued".to_owned()],
            Duration::from_secs(5),
        )
        .await
        .expect("queued run should be scheduled after startup reconcile");
    assert_eq!(scheduled[0].status, AgentTeamWorkerStatus::Completed);
    assert!(
        reconcile_alpha
            .contexts()
            .iter()
            .any(|context| context.turn_id == "run-queued"),
        "the queued unarchived agent_team run must reach the provider"
    );
    let archived_still_queued = storage
        .get_agent_team_worker("run-archived-queued")
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(
        archived_still_queued.status,
        AgentTeamWorkerStatus::Queued,
        "archived threads must not wake queued agent_team runs at startup"
    );
    let approval = storage
        .get_approval("run-active:req")
        .await
        .expect("approval")
        .expect("approval");
    assert_eq!(approval.status, ApprovalStatus::Cancelled);
    reconcile_handle.shutdown().await;

    // Live runtime: wait helper, then archive cascade cancels active and queued child runs.
    let alpha = provider();
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let waited = rig
        .submit(
            "spawn-wait",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                    "quick",
                )],
            ),
        )
        .await;
    let wait_run = spawn_result(&waited).workers.remove(0);
    let waited_runs = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&wait_run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("wait returns");
    assert_eq!(waited_runs.len(), 1);
    assert_eq!(waited_runs[0].status, AgentTeamWorkerStatus::Completed);

    rig.set_max_concurrency(1).await;
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let spawned = rig
        .submit(
            "spawn-archive",
            spawn_command(
                &rig.thread_id,
                vec![
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "active",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "queued",
                    ),
                ],
            ),
        )
        .await;
    let archive_runs = spawn_result(&spawned).workers;
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 2 }
        })
        .await
    );
    let archived = rig
        .submit(
            "archive-thread",
            Command::ThreadArchive {
                thread_id: rig.thread_id.clone(),
            },
        )
        .await;
    assert_eq!(archived.status, CommandStatus::Accepted);
    for run in &archive_runs {
        let cancelled = rig
            .storage
            .get_agent_team_worker(&run.worker_id)
            .await
            .expect("lookup")
            .expect("run");
        assert_eq!(cancelled.status, AgentTeamWorkerStatus::Cancelled);
    }
    let thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread")
        .expect("thread");
    assert!(thread.archived_at.is_some());
    assert!(alpha.cancel_calls() >= 1);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn read_only_guardrail_enforces_fail_closed_command_whitelist() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let blocked_commands = [
        "git branch foo",
        "git branch -d foo",
        "git diff --output=/tmp/leak",
        "sed --in-place 's/a/b/' README.md",
        "sed -i.bak 's/a/b/' README.md",
        "sed -n '1w /tmp/leak' README.md",
        "find . -fprint /tmp/leak",
        "find . -exec touch /tmp/leak {} +",
        "cargo test",
        "pnpm test",
        "ls > /tmp/leak",
    ];
    for (index, command) in blocked_commands.iter().enumerate() {
        alpha.queue_turn(MockTurnScript {
            events: vec![braid_core::ports::NormalizedAgentEvent::ApprovalRequested {
                request_id: format!("req-blocked-{index}"),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("Bash".to_owned()),
                    command: Some((*command).to_owned()),
                    payload: json!({ "command": command }),
                },
            }],
            await_approval: true,
            ..Default::default()
        });
        let response = rig
            .submit(
                &format!("spawn-blocked-{index}"),
                spawn_command(
                    &rig.thread_id,
                    vec![target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "read-only guardrail",
                    )],
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let run = spawn_result(&response).workers.remove(0);
        let finished = rig
            .handle
            .wait_agent_team_workers(
                &rig.thread_id,
                std::slice::from_ref(&run.worker_id),
                Duration::from_secs(5),
            )
            .await
            .expect("blocked run finishes");
        assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
        let (items, _) = rig
            .storage
            .list_agent_team_worker_items(&run.worker_id, 0, 100)
            .await
            .expect("history");
        assert!(
            items
                .iter()
                .any(|item| item.kind == AgentTeamWorkerItemKind::GuardrailBlocked),
            "command `{command}` must be blocked by the read-only guardrail"
        );
    }
    let decisions = alpha.approval_decisions();
    assert_eq!(decisions.len(), blocked_commands.len());
    assert!(
        decisions
            .iter()
            .all(|decision| decision.outcome == ApprovalOutcome::Denied)
    );

    for (index, command) in ["git status", "rg foo"].iter().enumerate() {
        alpha.queue_turn(MockTurnScript {
            events: vec![braid_core::ports::NormalizedAgentEvent::ApprovalRequested {
                request_id: format!("req-allowed-{index}"),
                kind: ApprovalKind::ToolApproval,
                request: ApprovalRequest {
                    tool_name: Some("Bash".to_owned()),
                    command: Some((*command).to_owned()),
                    payload: json!({ "command": command }),
                },
            }],
            await_approval: true,
            ..Default::default()
        });
        let response = rig
            .submit(
                &format!("spawn-allowed-{index}"),
                spawn_command(
                    &rig.thread_id,
                    vec![target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "read-only allowed",
                    )],
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let run = spawn_result(&response).workers.remove(0);
        assert!(
            wait_until(|| {
                let storage = rig.storage.clone();
                let thread_id = rig.thread_id.clone();
                async move {
                    !storage
                        .list_pending_approvals(&thread_id)
                        .await
                        .unwrap_or_default()
                        .is_empty()
                }
            })
            .await,
            "read-only command `{command}` must wait for normal approval"
        );
        let pending = rig
            .storage
            .list_pending_approvals(&rig.thread_id)
            .await
            .expect("pending approvals");
        let approval = pending.last().expect("pending approval");
        assert_eq!(
            approval.agent_team_worker_id.as_deref(),
            Some(run.worker_id.as_str())
        );
        let responded = rig
            .submit(
                &format!("approve-allowed-{index}"),
                Command::ApprovalRespond {
                    thread_id: rig.thread_id.clone(),
                    approval_id: approval.approval_id.clone(),
                    decision: approval_decision(ApprovalOutcome::Approved),
                    client_id: Some("test-client".to_owned()),
                },
            )
            .await;
        assert_eq!(responded.status, CommandStatus::Accepted);
        let finished = rig
            .handle
            .wait_agent_team_workers(
                &rig.thread_id,
                std::slice::from_ref(&run.worker_id),
                Duration::from_secs(5),
            )
            .await
            .expect("allowed run finishes");
        assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
        let (items, _) = rig
            .storage
            .list_agent_team_worker_items(&run.worker_id, 0, 100)
            .await
            .expect("history");
        assert!(
            items
                .iter()
                .all(|item| item.kind != AgentTeamWorkerItemKind::GuardrailBlocked),
            "read-only command `{command}` must not be blocked"
        );
    }
    assert_eq!(alpha.approval_decisions().len(), blocked_commands.len() + 2);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn read_only_guardrail_allows_opencode_read_permission_requests() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![braid_core::ports::NormalizedAgentEvent::ApprovalRequested {
            request_id: "req-read".to_owned(),
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest {
                tool_name: Some("read".to_owned()),
                command: Some("src/math.js".to_owned()),
                payload: json!({
                    "id": "req-read",
                    "sessionID": "session-1",
                    "action": "read",
                    "resources": ["src/math.js"],
                }),
            },
        }],
        await_approval: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-read-only",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "inspect math",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                !storage
                    .list_pending_approvals(&thread_id)
                    .await
                    .unwrap_or_default()
                    .is_empty()
            }
        })
        .await,
        "a read-only permission request must wait for normal approval"
    );
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    let approval = pending.last().expect("pending approval");
    let responded = rig
        .submit(
            "approve-read",
            Command::ApprovalRespond {
                thread_id: rig.thread_id.clone(),
                approval_id: approval.approval_id.clone(),
                decision: approval_decision(ApprovalOutcome::Approved),
                client_id: Some("test-client".to_owned()),
            },
        )
        .await;
    assert_eq!(responded.status, CommandStatus::Accepted);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("read-only run finishes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
    let (items, _) = rig
        .storage
        .list_agent_team_worker_items(&run.worker_id, 0, 100)
        .await
        .expect("history");
    assert!(
        items
            .iter()
            .all(|item| item.kind != AgentTeamWorkerItemKind::GuardrailBlocked),
        "a read permission request must not trigger the read-only guardrail"
    );
    assert_eq!(
        alpha
            .approval_decisions()
            .last()
            .map(|decision| &decision.outcome),
        Some(&ApprovalOutcome::Approved)
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn queued_auto_write_runs_do_not_share_write_after_slot_release() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    rig.set_max_concurrency(2).await;

    let active = rig
        .submit(
            "spawn-read-only-slots",
            spawn_command(
                &rig.thread_id,
                vec![
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "hold one",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(AgentTeamPermissionPolicy::ReadOnly),
                        "hold two",
                    ),
                ],
            ),
        )
        .await;
    assert_eq!(active.status, CommandStatus::Accepted);
    let active_runs = spawn_result(&active).workers;
    assert_eq!(active_runs.len(), 2);
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 2 }
        })
        .await,
        "read-only runs should occupy both slots"
    );

    let first = rig
        .submit(
            "spawn-queued-auto-write-1",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::AutoWrite),
                    "queued writer one",
                )],
            ),
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    let first_run = spawn_result(&first).workers.remove(0);
    assert_eq!(first_run.status, AgentTeamWorkerStatus::Queued);
    assert_eq!(
        first_run.isolation_mode,
        AgentTeamIsolationMode::SharedWrite
    );

    let second = rig
        .submit(
            "spawn-queued-auto-write-2",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::AutoWrite),
                    "queued writer two",
                )],
            ),
        )
        .await;
    assert_eq!(second.status, CommandStatus::Accepted);
    let second_run = spawn_result(&second).workers.remove(0);
    assert_eq!(second_run.status, AgentTeamWorkerStatus::Queued);
    assert_eq!(
        second_run.isolation_mode,
        AgentTeamIsolationMode::IsolatedWorktree,
        "a queued sibling write must force the next AutoWrite target into isolation"
    );

    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(MockTurnScript::default());
    for (index, run) in active_runs.iter().enumerate() {
        let cancelled = rig
            .submit(
                &format!("cancel-slot-{index}"),
                Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                    thread_id: rig.thread_id.clone(),
                    worker_id: run.worker_id.clone(),
                }),
            )
            .await;
        assert_eq!(cancelled.status, CommandStatus::Accepted);
    }
    let completed = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            &[first_run.worker_id.clone(), second_run.worker_id.clone()],
            Duration::from_secs(5),
        )
        .await
        .expect("queued auto writes finish");
    assert!(
        completed
            .iter()
            .all(|run| run.status == AgentTeamWorkerStatus::Completed)
    );
    let shared_write_count = completed
        .iter()
        .filter(|run| run.isolation_mode == AgentTeamIsolationMode::SharedWrite)
        .count();
    assert!(
        shared_write_count <= 1,
        "two promoted writers must never run as shared_write together: {completed:?}"
    );
    assert!(
        completed
            .iter()
            .any(|run| run.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree),
        "at least one queued writer must be isolated: {completed:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn archived_thread_rejects_agent_team_followup_and_retry() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-archive-resume",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                    "complete before archive",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let completed = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("initial run completes");
    assert_eq!(completed[0].status, AgentTeamWorkerStatus::Completed);

    let archived = rig
        .submit(
            "archive-parent",
            Command::ThreadArchive {
                thread_id: rig.thread_id.clone(),
            },
        )
        .await;
    assert_eq!(archived.status, CommandStatus::Accepted);

    let followup = rig
        .handle
        .submit(envelope(
            "followup-archived",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                text: "continue".to_owned(),
            }),
        ))
        .await;
    let error = followup.expect_err("follow-up on archived thread must be rejected");
    assert!(
        matches!(
            error,
            CoreError::InvalidRequest(ref message)
                if message == "cannot resume agent_team worker on archived thread"
        ),
        "unexpected error: {error:?}"
    );

    let retry = rig
        .handle
        .submit(envelope(
            "retry-archived",
            Command::AgentTeamWorkerRetry(AgentTeamWorkerRetryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                provider: None,
                model: None,
                reasoning_effort: None,
            }),
        ))
        .await;
    let error = retry.expect_err("retry on archived thread must be rejected");
    assert!(
        matches!(
            error,
            CoreError::InvalidRequest(ref message)
                if message == "cannot resume agent_team worker on archived thread"
        ),
        "unexpected error: {error:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_delete_rejects_active_agent_team_workers() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-delete-active",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                    "still running",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.contexts().is_empty() }
        })
        .await
    );
    let deleted = rig
        .submit(
            "delete-active-thread",
            Command::ThreadDelete {
                thread_id: rig.thread_id.clone(),
            },
        )
        .await;
    assert_eq!(deleted.status, CommandStatus::Rejected);
    let error = deleted.error.expect("rejection error");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(
        error.message.contains("Agent Team"),
        "unexpected message: {}",
        error.message
    );
    assert!(
        rig.storage
            .get_thread(&rig.thread_id)
            .await
            .expect("thread lookup")
            .is_some(),
        "rejected delete must keep the thread"
    );
    let _ = rig
        .submit(
            "cancel-before-shutdown",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id,
            }),
        )
        .await;
    rig.handle.shutdown().await;
}

async fn enable_auto_feedback(rig: &Rig) {
    let response = rig
        .submit(
            "enable-auto-feedback",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: None,
                auto_merge_if_clean: None,
                review_rounds_limit: None,
                auto_feedback_to_lead: Some(true),
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
}

async fn directed_wake_turns(rig: &Rig) -> Vec<braid_protocol::domain::Turn> {
    rig.storage
        .list_turns(&rig.thread_id)
        .await
        .expect("turns")
        .into_iter()
        .filter(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .collect()
}

#[tokio::test]
async fn agent_team_commands_are_core_and_do_not_depend_on_a_plugin_gate() {
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![provider()]).await;
    let response = rig
        .submit(
            "core-agent-list",
            Command::AgentTeamAgentList(AgentTeamAgentListParams {}),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let list: braid_protocol::rpc::AgentTeamAgentListResult =
        serde_json::from_value(response.data).expect("agent list");
    assert_eq!(list.agents.len(), 4);
    let policy = rig
        .submit(
            "core-policy",
            Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                max_concurrency: Some(2),
                auto_merge_if_clean: None,
                review_rounds_limit: None,
                auto_feedback_to_lead: None,
            }),
        )
        .await;
    assert_eq!(policy.status, CommandStatus::Accepted);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn plugins_changed_event_rides_the_summary_channel() {
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![provider()]).await;
    let mut raw = rig.handle.events();
    let mut global = rig
        .handle
        .bus()
        .open_global_subscription(&rig.storage)
        .await
        .expect("global subscription");
    rig.handle.publish_plugins_changed(7, "installed");

    let mut found_summary = None;
    for _ in 0..100 {
        if let Ok(Ok(envelope)) =
            tokio::time::timeout(Duration::from_millis(20), global.rx.recv()).await
            && matches!(envelope.event, ServerEvent::PluginsChanged { .. })
        {
            found_summary = Some(envelope);
            break;
        }
    }
    let envelope = found_summary.expect("PluginsChanged on summary channel");
    assert_eq!(envelope.stream_id, "host:plugins");
    assert_eq!(envelope.seq, 0);
    match envelope.event {
        ServerEvent::PluginsChanged { revision, reason } => {
            assert_eq!(revision, 7);
            assert_eq!(reason, "installed");
        }
        other => panic!("expected PluginsChanged, got {other:?}"),
    }

    let mut found_raw = false;
    for _ in 0..100 {
        if let Ok(Ok(envelope)) = tokio::time::timeout(Duration::from_millis(20), raw.recv()).await
            && matches!(envelope.event, ServerEvent::PluginsChanged { .. })
        {
            found_raw = true;
            break;
        }
    }
    assert!(found_raw, "raw subscribers also receive PluginsChanged");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn root_completion_auto_feedback_starts_idle_directed_wake_turn() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    enable_auto_feedback(&rig).await;
    let mut events = rig.handle.events();
    let report = complete_report("done", "map the codebase");
    alpha.queue_turn(report_script(&report));
    alpha.queue_turn(gated_script());

    let response = rig
        .submit(
            "spawn-feedback-idle",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "map the codebase",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    assert!(run.auto_feedback);
    assert_eq!(run.depth, 0);
    assert!(run.parent_worker_id.is_none());

    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("run completes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
    assert_eq!(finished[0].result_summary.as_deref(), Some(report.as_str()));
    assert_eq!(finished[0].reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished[0].verdict, Some(AgentTeamVerdict::Done));

    let stored = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert!(stored.summarized_to_lead);

    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    let wake_turn = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .expect("directed wake turn");
    assert_eq!(
        rig.storage
            .turn_wake_key(&wake_turn.turn_id)
            .await
            .expect("wake key"),
        Some(format!("agent-team-feedback:{}", run.worker_id))
    );
    assert_eq!(wake_turn.provider, "alpha");
    assert_eq!(wake_turn.model, "model-a");
    assert!(
        wake_turn
            .user_message
            .text
            .contains("[Agent Team feedback:")
    );
    assert!(wake_turn.user_message.text.contains("Agent: scout"));
    assert!(wake_turn.user_message.text.contains("Provider: alpha / m"));
    assert!(wake_turn.user_message.text.contains("Status: completed"));
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Reported verdict: done")
    );
    assert!(wake_turn.user_message.text.contains("Host verdict: done"));
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Goal: map the codebase")
    );
    assert!(wake_turn.user_message.text.contains("> **Status**: done"));
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Verification results: none")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Failed tool calls: none")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Evidence present: yes")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Successful evidence tool count: 0")
    );
    assert!(wake_turn.user_message.text.contains("unverified material"));
    assert!(wake_turn.user_message.text.contains("read-only checks"));
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Summarize this Agent Worker's output and conclusions")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("present the result to the user and stop for user confirmation")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Do not spawn additional Agent Team workers")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("report gaps as open items")
    );
    assert!(
        !wake_turn
            .user_message
            .text
            .contains("delegate downstream Agent Team members")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("do not modify code files directly in the main session")
    );

    let run_updated = recv_matching_event(&mut events, |event| {
        matches!(event, ServerEvent::AgentTeamWorkerUpdated { worker } if worker.worker_id == finished[0].worker_id && worker.summarized_to_lead)
    })
    .await;
    assert!(matches!(
        run_updated,
        ServerEvent::AgentTeamWorkerUpdated { .. }
    ));
    let turn_started = recv_matching_event(&mut events, |event| {
        matches!(event, ServerEvent::TurnStarted { turn } if turn.origin == Some(TurnOrigin::DirectedWake))
    })
    .await;
    match turn_started {
        ServerEvent::TurnStarted { turn } => {
            assert_eq!(turn.turn_id, wake_turn.turn_id);
            assert!(turn.user_message.text.contains("[Agent Team feedback:"));
        }
        other => panic!("expected TurnStarted, got {other:?}"),
    }
    let _thread_updated = recv_matching_event(&mut events, |event| {
        matches!(event, ServerEvent::ThreadUpdated { thread } if thread.thread_id == rig.thread_id)
    })
    .await;

    alpha.release_start();
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_mcp_tool_with_missing_evidence_feedback_reports_failure_and_verdicts() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    enable_auto_feedback(&rig).await;
    let report =
        "**Status**: done\n**Summary**: searched the docs\n**Open items**: none\n\nVERDICT: done";
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-fail-1".to_owned(),
                name: "mcp__braid-browser__web_search".to_owned(),
                input: json!({ "query": "worker results" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-fail-1".to_owned(),
                status: ToolCallStatus::Failed,
                output_preview: Some("Error: upstream timeout".to_owned()),
                exit_code: None,
                metadata: None,
            },
            NormalizedAgentEvent::TextDelta {
                text: report.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let response = rig
        .submit(
            "spawn-failed-mcp",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "search docs",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker completes")
        .remove(0);
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Gap));
    assert_eq!(finished.tool_execution.failed_calls.len(), 1);
    assert_eq!(
        finished.tool_execution.failed_calls[0].tool_call_id,
        "call-fail-1"
    );
    assert_eq!(
        finished.tool_execution.failed_calls[0].name,
        "mcp__braid-browser__web_search"
    );
    assert!(
        finished.tool_execution.failed_calls[0]
            .error
            .contains("upstream timeout")
    );
    assert_eq!(finished.tool_execution.evidence_count, 0);
    let stored = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("worker");
    assert_eq!(stored.tool_execution, finished.tool_execution);

    let wake_turn = directed_wake_turns(&rig)
        .await
        .into_iter()
        .next()
        .expect("directed wake");
    let feedback = &wake_turn.user_message.text;
    assert!(feedback.contains("Reported verdict: done"), "{feedback}");
    assert!(feedback.contains("Host verdict: gap"), "{feedback}");
    assert!(feedback.contains("Failed tool calls:"), "{feedback}");
    assert!(
        feedback.contains("`mcp__braid-browser__web_search` (call-fail-1)"),
        "{feedback}"
    );
    assert!(feedback.contains("upstream timeout"), "{feedback}");
    assert!(feedback.contains("Evidence present: no"), "{feedback}");
    assert!(
        feedback.contains("Successful evidence tool count: 0"),
        "{feedback}"
    );
    assert!(
        feedback.contains("Verification results: none"),
        "{feedback}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn manual_handoff_includes_trust_fields_failed_tool_and_unverified_instruction() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let report = "**Status**: done\n**Summary**: searched the docs\n**Evidence**: looks good 1\n\
                  **Open items**: none\n\nVERDICT: done";
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-fail-1".to_owned(),
                name: "mcp__braid-browser__web_search".to_owned(),
                input: json!({ "query": "worker results" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-fail-1".to_owned(),
                status: ToolCallStatus::Failed,
                output_preview: Some("Error: upstream timeout".to_owned()),
                exit_code: None,
                metadata: None,
            },
            NormalizedAgentEvent::TextDelta {
                text: report.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let mut worker_target = target(Some("scout"), Some("alpha"), Some("m"), None, "search docs");
    worker_target.auto_feedback = Some(false);
    let response = rig
        .submit(
            "spawn-handoff-failed-tool",
            spawn_command(&rig.thread_id, vec![worker_target]),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    assert!(!run.auto_feedback);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker completes")
        .remove(0);
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Gap));
    assert_eq!(finished.tool_execution.failed_calls.len(), 1);
    assert!(directed_wake_turns(&rig).await.is_empty());

    let handoff = rig
        .submit(
            "handoff-failed-tool",
            Command::AgentTeamWorkerHandoff(AgentTeamWorkerHandoffParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                note: Some("review failure".to_owned()),
            }),
        )
        .await;
    assert_eq!(handoff.status, CommandStatus::Accepted);
    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    let handoff_turn = turns
        .iter()
        .find(|turn| turn.user_message.text.contains("[Agent Team handoff:"))
        .expect("handoff lead turn");
    let message = &handoff_turn.user_message.text;
    assert!(message.contains("Status: completed"), "{message}");
    assert!(message.contains("Reported verdict: done"), "{message}");
    assert!(message.contains("Host verdict: gap"), "{message}");
    assert!(
        message.contains("> **Summary**: searched the docs"),
        "{message}"
    );
    assert!(message.contains("Note: review failure"), "{message}");
    assert!(message.contains("Verification results: none"), "{message}");
    assert!(message.contains("Failed tool calls:"), "{message}");
    assert!(
        message.contains("`mcp__braid-browser__web_search` (call-fail-1)"),
        "{message}"
    );
    assert!(message.contains("upstream timeout"), "{message}");
    assert!(message.contains("Evidence present: no"), "{message}");
    assert!(
        message.contains("Successful evidence tool count: 0"),
        "{message}"
    );
    assert!(message.contains("unverified material"), "{message}");
    assert!(message.contains("read-only checks"), "{message}");
    assert!(message.contains("wait for user confirmation"), "{message}");
    assert!(
        message.contains("Do not") && message.contains("follow-up work"),
        "{message}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_verification_feedback_shows_reported_and_host_blocked_verdicts() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    enable_auto_feedback(&rig).await;
    let report = complete_report("done", "verify failure");
    alpha.queue_turn(report_script(&report));
    let mut worker_target = target(
        Some("scout"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::ReadOnly),
        "verify failure feedback",
    );
    worker_target.task_packet.verify_commands = vec!["exit 3".to_owned()];
    let response = rig
        .submit(
            "spawn-feedback-blocked",
            spawn_command(&rig.thread_id, vec![worker_target]),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker completes")
        .remove(0);
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Blocked));

    let wake_turn = directed_wake_turns(&rig)
        .await
        .into_iter()
        .next()
        .expect("directed wake");
    let feedback = &wake_turn.user_message.text;
    assert!(feedback.contains("Reported verdict: done"), "{feedback}");
    assert!(feedback.contains("Host verdict: blocked"), "{feedback}");
    assert!(feedback.contains("Verification results:"), "{feedback}");
    assert!(feedback.contains("`exit 3`: fail"), "{feedback}");
    assert!(feedback.contains("exit 3"), "{feedback}");
    assert!(feedback.contains("Evidence present: yes"), "{feedback}");
    assert!(feedback.contains("Failed tool calls: none"), "{feedback}");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn complete_report_with_successful_evidence_tool_and_failed_tool_keeps_done() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    enable_auto_feedback(&rig).await;
    let report = complete_report("done", "read the spec and verified");
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-fail".to_owned(),
                name: "mcp__braid-browser__web_search".to_owned(),
                input: json!({ "query": "spec" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-fail".to_owned(),
                status: ToolCallStatus::Failed,
                output_preview: Some("search timed out".to_owned()),
                exit_code: None,
                metadata: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "call-read".to_owned(),
                name: "read".to_owned(),
                input: json!({ "path": "docs/spec.md" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "call-read".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("spec contents".to_owned()),
                exit_code: Some(0),
                metadata: None,
            },
            NormalizedAgentEvent::TextDelta {
                text: report.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let response = rig
        .submit(
            "spawn-complete-report",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "read spec",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker completes")
        .remove(0);
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.tool_execution.failed_calls.len(), 1);
    assert_eq!(finished.tool_execution.evidence_count, 1);

    let wake_turn = directed_wake_turns(&rig)
        .await
        .into_iter()
        .next()
        .expect("directed wake");
    let feedback = &wake_turn.user_message.text;
    assert!(feedback.contains("Reported verdict: done"), "{feedback}");
    assert!(feedback.contains("Host verdict: done"), "{feedback}");
    assert!(feedback.contains("Evidence present: yes"), "{feedback}");
    assert!(
        feedback.contains("Successful evidence tool count: 1"),
        "{feedback}"
    );
    assert!(feedback.contains("Failed tool calls:"), "{feedback}");
    assert!(feedback.contains("search timed out"), "{feedback}");
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_worker_feedback_keeps_error_fields_and_verdict_lines() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    enable_auto_feedback(&rig).await;
    alpha.queue_turn(MockTurnScript {
        fail: Some(("provider_error".to_owned(), "provider exploded".to_owned())),
        ..Default::default()
    });
    let response = rig
        .submit(
            "spawn-failed-worker",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "failing goal",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker terminal")
        .remove(0);
    assert_eq!(finished.status, AgentTeamWorkerStatus::Failed);
    assert_eq!(finished.error_code.as_deref(), Some("provider_error"));
    assert_eq!(finished.error_message.as_deref(), Some("provider exploded"));

    let wake_turn = directed_wake_turns(&rig)
        .await
        .into_iter()
        .next()
        .expect("directed wake");
    let feedback = &wake_turn.user_message.text;
    assert!(feedback.contains("Status: failed"), "{feedback}");
    assert!(feedback.contains("Reported verdict: none"), "{feedback}");
    assert!(feedback.contains("Host verdict: none"), "{feedback}");
    assert!(
        feedback.contains("Error code: provider_error"),
        "{feedback}"
    );
    assert!(
        feedback.contains("Error message: provider exploded"),
        "{feedback}"
    );
    assert!(feedback.contains("Evidence present: no"), "{feedback}");
    assert!(feedback.contains("Failed tool calls: none"), "{feedback}");
    assert!(
        feedback.contains("Verification results: none"),
        "{feedback}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn busy_parent_queues_auto_feedback_wake_at_tail_without_preempting() {
    let alpha = provider();
    let beta = named_provider("beta");
    let rig = Rig::new(
        tempfile::tempdir().expect("tempdir"),
        vec![alpha.clone(), beta.clone()],
    )
    .await;
    enable_auto_feedback(&rig).await;
    alpha.queue_turn(gated_script());
    let submitted = rig
        .submit(
            "busy-parent-turn",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "lead work in progress".to_owned(),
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
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted);
    let wait_active = wait_until(|| async {
        rig.storage
            .list_turns(&rig.thread_id)
            .await
            .map(|turns| {
                turns.iter().any(|turn| {
                    matches!(
                        turn.status,
                        TurnStatus::Preparing | TurnStatus::Running | TurnStatus::WaitingApproval
                    )
                })
            })
            .unwrap_or(false)
    })
    .await;
    assert!(wait_active, "parent turn should become active");
    let mut events = rig.handle.events();

    let response = rig
        .submit(
            "spawn-busy-feedback",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("beta"),
                    Some("b"),
                    None,
                    "busy goal",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("child completes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);

    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    let active_turn = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::User))
        .expect("parent user turn");
    assert!(matches!(
        active_turn.status,
        TurnStatus::Preparing | TurnStatus::Running
    ));
    let wake_turn = turns
        .iter()
        .find(|turn| turn.origin == Some(TurnOrigin::DirectedWake))
        .expect("queued wake turn");
    assert_eq!(wake_turn.status, TurnStatus::Queued);
    assert_eq!(wake_turn.queue_position, Some(1));
    assert_eq!(wake_turn.provider, "alpha");
    assert_eq!(
        rig.storage
            .turn_wake_key(&wake_turn.turn_id)
            .await
            .expect("wake key"),
        Some(format!("agent-team-feedback:{}", run.worker_id))
    );
    assert!(wake_turn.user_message.text.contains("Goal: busy goal"));
    assert_eq!(beta.start_calls(), 1, "child provider started once");
    assert_eq!(
        alpha.start_calls(),
        1,
        "queued wake must not start while the parent turn is active"
    );

    let _queued = recv_matching_event(&mut events, |event| {
        matches!(event, ServerEvent::TurnQueued { turn } if turn.origin == Some(TurnOrigin::DirectedWake))
    })
    .await;
    let _thread_updated = recv_matching_event(&mut events, |event| {
        matches!(event, ServerEvent::ThreadUpdated { thread } if thread.thread_id == rig.thread_id)
    })
    .await;
    let _queue_changed = recv_matching_event(&mut events, |event| {
        matches!(event, ServerEvent::QueueChanged { thread_id, .. } if *thread_id == rig.thread_id)
    })
    .await;

    alpha.release_start();
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn retry_and_repeated_terminal_do_not_duplicate_auto_feedback_wake() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    enable_auto_feedback(&rig).await;
    let response = rig
        .submit(
            "spawn-idempotent-feedback",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "idempotent goal",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    rig.handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("first completion");
    let wait_wake = wait_until(|| async { !directed_wake_turns(&rig).await.is_empty() }).await;
    assert!(wait_wake);
    let wakes_before = directed_wake_turns(&rig).await;
    assert_eq!(wakes_before.len(), 1);
    let turns_before = rig
        .storage
        .list_turns(&rig.thread_id)
        .await
        .expect("turns")
        .len();

    let retry = rig
        .submit(
            "retry-feedback-run",
            Command::AgentTeamWorkerRetry(AgentTeamWorkerRetryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                provider: Some("alpha".to_owned()),
                model: Some("model-b".to_owned()),
                reasoning_effort: None,
            }),
        )
        .await;
    assert_eq!(retry.status, CommandStatus::Accepted);
    let retried = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("retry completion");
    assert_eq!(retried[0].status, AgentTeamWorkerStatus::Completed);
    tokio::time::sleep(Duration::from_millis(120)).await;
    let wakes_after = directed_wake_turns(&rig).await;
    assert_eq!(wakes_after.len(), 1);
    assert_eq!(
        wakes_after[0].turn_id, wakes_before[0].turn_id,
        "retry must not create a duplicate wake turn"
    );
    let turns_after = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    assert_eq!(turns_after.len(), turns_before);
    let stored = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert!(stored.summarized_to_lead);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn disabled_auto_feedback_preserves_manual_handoff_in_both_toggles() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;

    // The rig explicitly disables the global auto_feedback_to_lead policy.
    let response = rig
        .submit(
            "spawn-no-feedback-policy",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "policy off",
                )],
            ),
        )
        .await;
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("run completes");
    assert!(finished[0].summarized_to_lead);
    assert!(finished[0].consumed_by_wait);
    assert!(directed_wake_turns(&rig).await.is_empty());
    let handoff = rig
        .submit(
            "manual-handoff-policy-off",
            Command::AgentTeamWorkerHandoff(AgentTeamWorkerHandoffParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                note: Some("manual review".to_owned()),
            }),
        )
        .await;
    assert_eq!(handoff.status, CommandStatus::Accepted);
    assert_eq!(handoff.data["summarized_to_lead"], json!(true));

    enable_auto_feedback(&rig).await;
    let mut target_off = target(Some("scout"), Some("alpha"), Some("m"), None, "target off");
    target_off.auto_feedback = Some(false);
    let response = rig
        .submit(
            "spawn-no-feedback-target",
            spawn_command(&rig.thread_id, vec![target_off]),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    assert!(!run.auto_feedback);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("target-off run completes");
    assert!(finished[0].summarized_to_lead);
    assert!(finished[0].consumed_by_wait);
    assert!(directed_wake_turns(&rig).await.is_empty());
    let handoff = rig
        .submit(
            "manual-handoff-target-off",
            Command::AgentTeamWorkerHandoff(AgentTeamWorkerHandoffParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                note: None,
            }),
        )
        .await;
    assert_eq!(handoff.status, CommandStatus::Accepted);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_root_run_triggers_auto_feedback_with_error_details() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    enable_auto_feedback(&rig).await;
    alpha.queue_turn(MockTurnScript {
        fail: Some(("child_boom".to_owned(), "child exploded".to_owned())),
        ..Default::default()
    });
    let response = rig
        .submit(
            "spawn-failed-feedback",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "fail goal",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("failed run terminal");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Failed);
    assert_eq!(finished[0].error_code.as_deref(), Some("child_boom"));
    let wake_turn = directed_wake_turns(&rig)
        .await
        .into_iter()
        .next()
        .expect("failed run feedback wake");
    assert!(wake_turn.user_message.text.contains("Status: failed"));
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Error code: child_boom")
    );
    assert!(
        wake_turn
            .user_message
            .text
            .contains("Error message: child exploded")
    );
    assert!(wake_turn.user_message.text.contains("Goal: fail goal"));
    let stored = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert!(stored.summarized_to_lead);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delegates_one_layer_and_clamps_child_permissions() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(gated_script());
    alpha.queue_turn(gated_script());

    let response = rig
        .submit(
            "spawn-orchestrator",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("orchestrator"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "coordinate",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let root = spawn_result(&response).workers.remove(0);
    assert_eq!(root.depth, 0);
    assert!(root.parent_worker_id.is_none());
    assert!(root.auto_feedback);

    let mut child_target = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        None,
        "implement a unit",
    );
    child_target.auto_feedback = Some(true);
    let child_response = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(&rig.thread_id, vec![child_target]),
            Some(root.worker_id.clone()),
        )
        .await
        .expect("delegated spawn answered");
    assert_eq!(
        child_response.status,
        CommandStatus::Accepted,
        "{child_response:?}"
    );
    let child = spawn_result(&child_response).workers.remove(0);
    assert_eq!(
        child.parent_worker_id.as_deref(),
        Some(root.worker_id.as_str())
    );
    assert_eq!(child.depth, 1);
    assert!(!child.auto_feedback, "child runs never auto-feedback");
    assert_eq!(
        root.permission_policy,
        AgentTeamPermissionPolicy::ReadOnly,
        "the orchestrator itself remains read-only under a Supervised session"
    );
    assert_eq!(
        child.permission_policy,
        AgentTeamPermissionPolicy::IsolatedWrite,
        "an orchestrator child implementer inherits the Supervised session IsolatedWrite policy"
    );
    assert_eq!(
        child.isolation_mode,
        AgentTeamIsolationMode::IsolatedWorktree
    );

    let wait_contexts = wait_until(|| async { alpha.contexts().len() >= 2 }).await;
    assert!(
        wait_contexts,
        "both orchestrator and child contexts recorded"
    );
    let contexts = alpha.contexts();
    let root_context = contexts
        .iter()
        .find(|context| context.turn_id == root.worker_id)
        .expect("root context");
    assert!(!root_context.agent_team_leaf);
    assert_eq!(
        root_context.agent_team_run_id.as_deref(),
        Some(root.worker_id.as_str())
    );
    assert_eq!(root_context.agent_team_depth, 0);
    assert!(root_context.agent_team_can_delegate);
    assert_eq!(root_context.agent_team_max_child_depth, 1);
    assert!(
        !root_context
            .env
            .contains(&("BRAID_AGENT_TEAM_LEAF".to_owned(), "1".to_owned())),
        "orchestrator root keeps delegation enabled"
    );
    assert!(
        !root_context
            .env
            .iter()
            .any(|(key, _)| key == "BRAID_HOST_URL" || key == "BRAID_TOKEN"),
        "agent_team runs never receive host admin tokens"
    );
    let child_context = contexts
        .iter()
        .find(|context| context.turn_id == child.worker_id)
        .expect("child context");
    assert!(child_context.agent_team_leaf);
    assert_eq!(
        child_context.agent_team_run_id.as_deref(),
        Some(child.worker_id.as_str())
    );
    assert_eq!(child_context.agent_team_depth, 1);
    assert!(!child_context.agent_team_can_delegate);
    assert!(
        child_context
            .env
            .contains(&("BRAID_AGENT_TEAM_LEAF".to_owned(), "1".to_owned())),
        "leaf child receives BRAID_AGENT_TEAM_LEAF=1"
    );

    let scoped = rig
        .handle
        .list_agent_team_workers_scoped(&rig.thread_id, Some(&root.worker_id))
        .await
        .expect("scoped list");
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].worker_id, child.worker_id);
    assert!(
        rig.handle
            .get_agent_team_worker_scoped(&rig.thread_id, &root.worker_id, Some(&root.worker_id))
            .await
            .expect("scoped root lookup")
            .is_none()
    );
    let scoped_child = rig
        .handle
        .get_agent_team_worker_scoped(&rig.thread_id, &child.worker_id, Some(&root.worker_id))
        .await
        .expect("scoped child lookup")
        .expect("child in scope");
    assert_eq!(scoped_child.worker_id, child.worker_id);
    assert!(
        rig.handle
            .list_agent_team_workers_scoped(&rig.thread_id, Some("outside-run"))
            .await
            .expect("outside scoped list")
            .is_empty()
    );

    let nested = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "too deep",
                )],
            ),
            Some(child.worker_id.clone()),
        )
        .await
        .expect("nested spawn answered");
    assert_eq!(nested.status, CommandStatus::Rejected);
    let error = nested.error.expect("nested rejection");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(
        error.message.contains("cannot delegate"),
        "leaf parent rejection message: {}",
        error.message
    );

    let sibling_response = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "sibling",
                )],
            ),
            Some(root.worker_id.clone()),
        )
        .await
        .expect("sibling spawn answered");
    assert_eq!(sibling_response.status, CommandStatus::Accepted);
    let sibling = spawn_result(&sibling_response).workers.remove(0);
    let waited = rig
        .handle
        .wait_agent_team_workers_scoped(
            &rig.thread_id,
            std::slice::from_ref(&sibling.worker_id),
            Some(&root.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("scoped wait");
    assert_eq!(waited[0].worker_id, sibling.worker_id);
    assert!(
        rig.handle
            .wait_agent_team_workers_scoped(
                &rig.thread_id,
                std::slice::from_ref(&sibling.worker_id),
                Some(&child.worker_id),
                Duration::from_secs(1),
            )
            .await
            .is_err(),
        "another caller cannot wait on a run outside its subtree"
    );
    alpha.release_start();
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_depth_limit_and_inactive_or_cross_thread_parents_reject_delegation() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(gated_script());
    alpha.queue_turn(gated_script());

    let response = rig
        .submit(
            "spawn-orchestrator-depth",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("orchestrator"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "root",
                )],
            ),
        )
        .await;
    let root = spawn_result(&response).workers.remove(0);
    let child_response = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("orchestrator"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "child",
                )],
            ),
            Some(root.worker_id.clone()),
        )
        .await
        .expect("child orchestrator spawn");
    assert_eq!(child_response.status, CommandStatus::Accepted);
    let child = spawn_result(&child_response).workers.remove(0);
    assert_eq!(child.depth, 1);

    let too_deep = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "grandchild",
                )],
            ),
            Some(child.worker_id.clone()),
        )
        .await
        .expect("depth-limit spawn answered");
    assert_eq!(too_deep.status, CommandStatus::Rejected);
    let error = too_deep.error.expect("depth error");
    assert!(
        error.message.contains("max child depth"),
        "depth rejection message: {}",
        error.message
    );

    let cancel = rig
        .submit(
            "cancel-depth-parent",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: child.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancel.status, CommandStatus::Accepted);
    let inactive = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "inactive",
                )],
            ),
            Some(child.worker_id.clone()),
        )
        .await
        .expect("inactive parent spawn answered");
    assert_eq!(inactive.status, CommandStatus::Rejected);
    assert!(
        inactive
            .error
            .expect("inactive error")
            .message
            .contains("not active")
    );

    let current_thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread")
        .expect("thread exists");
    let other_thread_response = rig
        .submit(
            "create-other-thread",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: current_thread.project_id.clone(),
                title: "Other Thread".to_owned(),
                provider: "alpha".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        )
        .await;
    assert_eq!(other_thread_response.status, CommandStatus::Accepted);
    let other_thread_id = other_thread_response.data["thread_id"]
        .as_str()
        .expect("other thread id")
        .to_owned();
    let foreign = seeded_run(
        "foreign-parent-run",
        &other_thread_id,
        &current_thread.workspace_id,
        AgentTeamWorkerStatus::Running,
    );
    rig.storage
        .insert_agent_team_worker(&foreign)
        .await
        .expect("foreign run inserted");
    let cross_thread = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "cross",
                )],
            ),
            Some(foreign.worker_id.clone()),
        )
        .await
        .expect("cross-thread spawn answered");
    assert_eq!(cross_thread.status, CommandStatus::Rejected);
    assert!(
        cross_thread
            .error
            .expect("cross-thread error")
            .message
            .contains("belongs to another thread")
    );
    alpha.release_start();
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn non_delegating_parent_rejects_caller_spawn() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(gated_script());
    let response = rig
        .submit(
            "spawn-scout-parent",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "scout root",
                )],
            ),
        )
        .await;
    let root = spawn_result(&response).workers.remove(0);
    let rejection = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "nested",
                )],
            ),
            Some(root.worker_id.clone()),
        )
        .await
        .expect("non-delegating spawn answered");
    assert_eq!(rejection.status, CommandStatus::Rejected);
    let error = rejection.error.expect("rejection error");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(error.message.contains("cannot delegate"));
    alpha.release_start();
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn scoped_caller_cannot_operate_outside_direct_child_subtree() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(gated_script());
    alpha.queue_turn(gated_script());

    let caller_response = rig
        .submit(
            "spawn-scope-caller",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("orchestrator"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "caller",
                )],
            ),
        )
        .await;
    assert_eq!(caller_response.status, CommandStatus::Accepted);
    let caller = spawn_result(&caller_response).workers.remove(0);

    let outside_response = rig
        .submit(
            "spawn-scope-outside",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "outside",
                )],
            ),
        )
        .await;
    assert_eq!(outside_response.status, CommandStatus::Accepted);
    let outside = spawn_result(&outside_response).workers.remove(0);
    assert!(outside.parent_worker_id.is_none());

    let isolated_response = rig
        .submit(
            "spawn-scope-isolated",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::IsolatedWrite),
                    "isolated outside",
                )],
            ),
        )
        .await;
    assert_eq!(isolated_response.status, CommandStatus::Accepted);
    let isolated = spawn_result(&isolated_response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&isolated.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("isolated run completes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);
    assert_eq!(
        finished[0].isolation_mode,
        AgentTeamIsolationMode::IsolatedWorktree
    );
    assert_eq!(
        finished[0].worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );
    let caller_id = Some(caller.worker_id.as_str());

    let history = rig
        .submit_with_caller(
            "scope-history-outside",
            Command::AgentTeamWorkerHistory(AgentTeamWorkerHistoryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: outside.worker_id.clone(),
                after_sequence: 0,
                limit: None,
            }),
            caller_id,
        )
        .await;
    assert_eq!(history.status, CommandStatus::Rejected);
    assert_eq!(
        history.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );
    assert!(
        history
            .error
            .expect("history error")
            .message
            .contains("not found")
    );

    let steer = rig
        .submit_with_caller(
            "scope-steer-outside",
            Command::AgentTeamWorkerSteer(AgentTeamWorkerSteerParams {
                thread_id: rig.thread_id.clone(),
                worker_id: outside.worker_id.clone(),
                text: "hijack".to_owned(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(steer.status, CommandStatus::Rejected);
    assert_eq!(
        steer.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    let followup = rig
        .submit_with_caller(
            "scope-followup-outside",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: outside.worker_id.clone(),
                text: "hijack".to_owned(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Rejected);
    assert_eq!(
        followup.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    let cancel = rig
        .submit_with_caller(
            "scope-cancel-outside",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: outside.worker_id.clone(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(cancel.status, CommandStatus::Rejected);
    assert_eq!(
        cancel.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    let retry = rig
        .submit_with_caller(
            "scope-retry-outside",
            Command::AgentTeamWorkerRetry(AgentTeamWorkerRetryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: outside.worker_id.clone(),
                provider: Some("alpha".to_owned()),
                model: Some("model-hijack".to_owned()),
                reasoning_effort: None,
            }),
            caller_id,
        )
        .await;
    assert_eq!(retry.status, CommandStatus::Rejected);
    assert_eq!(
        retry.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    let handoff = rig
        .submit_with_caller(
            "scope-handoff-outside",
            Command::AgentTeamWorkerHandoff(AgentTeamWorkerHandoffParams {
                thread_id: rig.thread_id.clone(),
                worker_id: outside.worker_id.clone(),
                note: Some("hijack".to_owned()),
            }),
            caller_id,
        )
        .await;
    assert_eq!(handoff.status, CommandStatus::Rejected);
    assert_eq!(
        handoff.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    let merge = rig
        .submit_with_caller(
            "scope-merge-outside",
            Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                thread_id: rig.thread_id.clone(),
                worker_id: isolated.worker_id.clone(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(merge.status, CommandStatus::Rejected);
    assert_eq!(
        merge.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    let discard = rig
        .submit_with_caller(
            "scope-discard-outside",
            Command::AgentTeamWorktreeDiscard(AgentTeamWorktreeDiscardParams {
                thread_id: rig.thread_id.clone(),
                worker_id: isolated.worker_id.clone(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(discard.status, CommandStatus::Rejected);
    assert_eq!(
        discard.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound)
    );

    // Every rejected command left the outside target state untouched.
    let outside_after = rig
        .storage
        .get_agent_team_worker(&outside.worker_id)
        .await
        .expect("outside lookup")
        .expect("outside run");
    assert_eq!(outside_after.status, outside.status);
    assert_eq!(outside_after.provider, outside.provider);
    assert_eq!(outside_after.model, outside.model);
    assert_eq!(outside_after.item_count, 0);
    assert_eq!(outside_after.last_sequence, 0);
    assert!(!outside_after.summarized_to_lead);
    let items = rig
        .storage
        .list_agent_team_worker_items(&outside.worker_id, 0, 20)
        .await
        .expect("outside items")
        .0;
    assert!(items.is_empty(), "rejected steer/followup added no items");
    let isolated_after = rig
        .storage
        .get_agent_team_worker(&isolated.worker_id)
        .await
        .expect("isolated lookup")
        .expect("isolated run");
    assert_eq!(
        isolated_after.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );
    let workspace = rig
        .storage
        .get_workspace(&isolated_after.workspace_id)
        .await
        .expect("workspace lookup")
        .expect("isolated workspace");
    assert_eq!(
        workspace.status,
        braid_protocol::domain::WorkspaceStatus::Active
    );
    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    assert!(
        turns.is_empty(),
        "rejected handoff must not start a parent turn"
    );

    alpha.release_start();
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn scoped_caller_can_operate_on_direct_child_subtree() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(gated_script());
    alpha.queue_turn(gated_script());

    let caller_response = rig
        .submit(
            "spawn-allowed-caller",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("orchestrator"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "caller",
                )],
            ),
        )
        .await;
    let caller = spawn_result(&caller_response).workers.remove(0);
    let child_response = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "direct active",
                )],
            ),
            Some(caller.worker_id.clone()),
        )
        .await
        .expect("direct child spawn");
    assert_eq!(child_response.status, CommandStatus::Accepted);
    let child = spawn_result(&child_response).workers.remove(0);
    assert_eq!(
        child.parent_worker_id.as_deref(),
        Some(caller.worker_id.as_str())
    );
    let caller_id = Some(caller.worker_id.as_str());

    let history = rig
        .submit_with_caller(
            "scope-history-child",
            Command::AgentTeamWorkerHistory(AgentTeamWorkerHistoryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: child.worker_id.clone(),
                after_sequence: 0,
                limit: None,
            }),
            caller_id,
        )
        .await;
    assert_eq!(history.status, CommandStatus::Accepted);

    let steer = rig
        .submit_with_caller(
            "scope-steer-child",
            Command::AgentTeamWorkerSteer(AgentTeamWorkerSteerParams {
                thread_id: rig.thread_id.clone(),
                worker_id: child.worker_id.clone(),
                text: "scoped steer".to_owned(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(steer.status, CommandStatus::Accepted);
    let items = rig
        .storage
        .list_agent_team_worker_items(&child.worker_id, 0, 20)
        .await
        .expect("child items")
        .0;
    assert!(
        items
            .iter()
            .any(|item| item.kind == AgentTeamWorkerItemKind::UserSteer
                && item.text == "scoped steer")
    );

    let cancel = rig
        .submit_with_caller(
            "scope-cancel-child",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: child.worker_id.clone(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(cancel.status, CommandStatus::Accepted);
    let cancelled = rig
        .storage
        .get_agent_team_worker(&child.worker_id)
        .await
        .expect("lookup")
        .expect("child");
    assert_eq!(cancelled.status, AgentTeamWorkerStatus::Cancelled);

    let terminal_response = rig
        .handle
        .spawn_agent_team_workers_for_caller(
            spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "direct terminal",
                )],
            ),
            Some(caller.worker_id.clone()),
        )
        .await
        .expect("terminal child spawn");
    assert_eq!(terminal_response.status, CommandStatus::Accepted);
    let terminal = spawn_result(&terminal_response).workers.remove(0);
    rig.handle
        .wait_agent_team_workers_scoped(
            &rig.thread_id,
            std::slice::from_ref(&terminal.worker_id),
            caller_id,
            Duration::from_secs(5),
        )
        .await
        .expect("terminal child completes");

    let retry = rig
        .submit_with_caller(
            "scope-retry-child",
            Command::AgentTeamWorkerRetry(AgentTeamWorkerRetryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: terminal.worker_id.clone(),
                provider: Some("alpha".to_owned()),
                model: Some("model-retry".to_owned()),
                reasoning_effort: None,
            }),
            caller_id,
        )
        .await;
    assert_eq!(retry.status, CommandStatus::Accepted);
    let retried = rig
        .handle
        .wait_agent_team_workers_scoped(
            &rig.thread_id,
            std::slice::from_ref(&terminal.worker_id),
            caller_id,
            Duration::from_secs(5),
        )
        .await
        .expect("retried child completes");
    assert_eq!(retried[0].model, "model-retry");

    let followup = rig
        .submit_with_caller(
            "scope-followup-child",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: terminal.worker_id.clone(),
                text: "scoped followup".to_owned(),
            }),
            caller_id,
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Accepted);
    rig.handle
        .wait_agent_team_workers_scoped(
            &rig.thread_id,
            std::slice::from_ref(&terminal.worker_id),
            caller_id,
            Duration::from_secs(5),
        )
        .await
        .expect("followed-up child completes");
    let items = rig
        .storage
        .list_agent_team_worker_items(&terminal.worker_id, 0, 20)
        .await
        .expect("terminal items")
        .0;
    assert!(
        items
            .iter()
            .any(|item| item.kind == AgentTeamWorkerItemKind::UserFollowup
                && item.text == "scoped followup")
    );

    let handoff = rig
        .submit_with_caller(
            "scope-handoff-child",
            Command::AgentTeamWorkerHandoff(AgentTeamWorkerHandoffParams {
                thread_id: rig.thread_id.clone(),
                worker_id: terminal.worker_id.clone(),
                note: Some("scoped handoff".to_owned()),
            }),
            caller_id,
        )
        .await;
    assert_eq!(handoff.status, CommandStatus::Accepted);
    assert_eq!(handoff.data["summarized_to_lead"], json!(true));

    alpha.release_start();
    rig.handle.shutdown().await;
}

#[test]
fn delegation_prompts_require_user_confirmation_before_follow_up_workers() {
    assert!(
        braid_protocol::AGENT_TEAM_WORKER_ROUTINE.contains("wait for user confirmation"),
        "worker routine must tell the lead to wait for user confirmation"
    );
    assert!(
        braid_protocol::AGENT_TEAM_WORKER_ROUTINE
            .contains("do not automatically spawn follow-up workers"),
        "worker routine must forbid automatic follow-up workers"
    );
    let prompt = braid_core::runtime::agent_team_agents::DEFAULT_ORCHESTRATOR_PROMPT;
    assert!(prompt.contains("report real gaps instead of automatically expanding work"));
    assert!(!prompt.contains("request follow-up work only when a real gap remains"));
    let instructions = braid_core::ports::TURN_INSTRUCTIONS;
    assert!(
        instructions.contains("wait for user confirmation")
            && instructions.contains("do not automatically spawn follow-up workers"),
        "TURN_INSTRUCTIONS must stop automatic follow-up delegation"
    );
    assert!(
        instructions.contains("required_capabilities")
            && instructions.contains("verify_exit_codes"),
        "TURN_INSTRUCTIONS must document spawn preflight options"
    );
    let leader = braid_core::ports::ORCHESTRATOR_LEADER_INSTRUCTIONS;
    assert!(
        leader.contains("never edit, create or delete business source or test files yourself")
            && leader.contains("must not execute any code modification before the `plan_confirm`")
            && leader.contains("Never skip research")
            && leader.contains("all code research is performed by `scout` workers")
            && leader.contains("all code implementation by `implementer` workers"),
        "ORCHESTRATOR_LEADER_INSTRUCTIONS must forbid direct edits before plan_confirm"
    );
    assert!(
        leader.contains("question")
            && leader.contains("ask_user")
            && leader.contains("plan confirmation card")
            && leader.contains("Confirm plan and run")
            && leader.contains("Request revision")
            && leader.contains("agent_team_workflow_submit_plan"),
        "ORCHESTRATOR_LEADER_INSTRUCTIONS must forbid re-asking plan approval via question tools"
    );
}

#[tokio::test]
async fn worker_nonce_is_persisted_and_only_injected_into_the_first_turn_prompt() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(MockTurnScript::default());
    let response = rig
        .submit(
            "spawn-nonce",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "inspect worker nonce",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let run = spawn_result(&response).workers.remove(0);
    let nonce = rig
        .storage
        .get_agent_team_worker_nonce(&run.worker_id)
        .await
        .expect("nonce lookup")
        .expect("spawn persists a worker nonce");
    assert_eq!(nonce.len(), 32, "nonce is 128-bit lowercase hex");
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.contexts().is_empty() }
        })
        .await,
        "first worker context recorded"
    );
    let contexts = alpha.contexts();
    let first = contexts
        .iter()
        .find(|context| context.turn_id == run.worker_id)
        .expect("first worker context");
    let instructions = first.session_instructions.clone().unwrap_or_default();
    assert!(
        instructions.contains(&format!("worker_nonce={nonce}")),
        "first-turn guardrails must carry the worker nonce: {instructions}"
    );
    assert!(
        instructions.contains("Leaf communication"),
        "guardrails must describe the leaf communication restriction"
    );
    assert!(
        !first.user_message.text.contains(&nonce),
        "the nonce must never leak into the user message"
    );
    assert!(
        first.env.iter().all(|(_, value)| !value.contains(&nonce)),
        "the nonce must never leak into the worker environment"
    );

    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&run.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker completes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);

    alpha.queue_turn(MockTurnScript::default());
    let followup = rig
        .submit(
            "followup-nonce",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                text: "please continue".to_owned(),
            }),
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Accepted, "{followup:?}");
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 2 }
        })
        .await,
        "follow-up worker context recorded"
    );
    let contexts = alpha.contexts();
    let second = contexts
        .iter()
        .find(|context| {
            context.turn_id == run.worker_id && context.user_message.text == "please continue"
        })
        .expect("second worker context");
    assert!(
        second.provider_session_id.is_some(),
        "the follow-up reuses the provider session"
    );
    let second_instructions = second.session_instructions.clone().unwrap_or_default();
    assert!(
        second_instructions.contains("Leaf communication"),
        "guardrails are still present on the resumed session"
    );
    assert!(
        !second_instructions.contains(&nonce) && !second_instructions.contains("worker_nonce="),
        "the nonce must not be reinjected into a resumed session: {second_instructions}"
    );
    assert!(
        !second.user_message.text.contains(&nonce),
        "the follow-up user message must not carry the nonce"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn waiting_decision_lifecycle_notifies_leader_and_resumes_same_provider_session() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    rig.set_max_concurrency(1).await;
    alpha.queue_turn(MockTurnScript {
        start_delay: Some(Duration::from_millis(500)),
        ..Default::default()
    });
    let response = rig
        .submit(
            "spawn-decision-worker",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("implementer"),
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                    "request a decision",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let worker = spawn_result(&response).workers.remove(0);
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.contexts().is_empty() }
        })
        .await,
        "first worker context recorded"
    );
    let (decision_worker, decision) = rig
        .handle
        .request_agent_team_worker_decision(
            &worker.worker_id,
            "Choose an API shape",
            vec!["A".to_owned(), "B".to_owned()],
            Some("A".to_owned()),
            Some("affects the public API".to_owned()),
        )
        .await
        .expect("decision request should succeed");
    assert_eq!(decision.status, AgentTeamWorkerDecisionStatus::Pending);
    assert_eq!(decision.question, "Choose an API shape");
    assert_eq!(decision.options, vec!["A".to_owned(), "B".to_owned()]);
    assert!(decision_worker.pending_decision.is_some());

    let queued_response = rig
        .submit(
            "spawn-queued-after-decision",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "queued second worker",
                )],
            ),
        )
        .await;
    assert_eq!(
        queued_response.status,
        CommandStatus::Accepted,
        "{queued_response:?}"
    );
    let queued_worker = spawn_result(&queued_response).workers.remove(0);
    assert_eq!(queued_worker.status, AgentTeamWorkerStatus::Queued);

    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = worker.worker_id.clone();
            async move {
                storage
                    .get_agent_team_worker(&worker_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::WaitingDecision)
            }
        })
        .await,
        "worker must enter WaitingDecision when its turn completes with a pending decision"
    );
    let stored = rig
        .storage
        .get_agent_team_worker(&worker.worker_id)
        .await
        .expect("worker lookup")
        .expect("worker row");
    assert!(stored.pending_decision.is_some());
    assert_eq!(
        stored
            .pending_decision
            .as_ref()
            .map(|pending| pending.decision_id.as_str()),
        Some(decision.decision_id.as_str())
    );
    let original_session = stored
        .provider_session_id
        .clone()
        .expect("first turn provider session");
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 2 }
        })
        .await,
        "WaitingDecision must free the concurrency slot for the queued worker"
    );

    let wait_started = std::time::Instant::now();
    let waited = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&worker.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("wait returns immediately for WaitingDecision");
    assert!(
        wait_started.elapsed() < Duration::from_secs(1),
        "WaitingDecision wait must not block until timeout: {:?}",
        wait_started.elapsed()
    );
    assert_eq!(waited[0].status, AgentTeamWorkerStatus::WaitingDecision);
    assert!(waited[0].pending_decision.is_some());
    let after_wait = rig
        .storage
        .get_agent_team_worker(&worker.worker_id)
        .await
        .expect("worker lookup")
        .expect("worker row");
    assert!(
        !after_wait.consumed_by_wait && !after_wait.summarized_to_lead,
        "WaitingDecision must not be consumed by wait"
    );

    let turns = rig
        .storage
        .list_turns(&rig.thread_id)
        .await
        .expect("thread turns");
    let wake = turns
        .iter()
        .find(|turn| turn.wake_source == Some(DirectedWakeSource::AgentTeamDecision))
        .expect("decision DirectedWake turn");
    assert_eq!(wake.origin, Some(TurnOrigin::DirectedWake));
    assert_eq!(wake.wake_of_turn_id, worker.parent_turn_id);
    let wake_key = rig
        .storage
        .turn_wake_key(&wake.turn_id)
        .await
        .expect("wake key lookup");
    assert_eq!(
        wake_key.as_deref(),
        Some(format!("agent-team-decision:{}", decision.decision_id).as_str())
    );
    let wake_text = &wake.user_message.text;
    assert!(wake_text.contains(&decision.decision_id), "{wake_text}");
    let direction = worker.direction.as_deref().expect("direction assigned");
    assert!(
        wake_text.contains(&format!("@implementer/{direction}")),
        "decision wake message must carry the reply handle: {wake_text}"
    );

    alpha.queue_turn(MockTurnScript::default());
    let reply = rig
        .handle
        .reply_agent_team_worker(
            rig.thread_id.clone(),
            format!("@implementer/{direction}"),
            "Use option A".to_owned(),
            Some(decision.decision_id.clone()),
            None,
            true,
        )
        .await
        .expect("leader reply should succeed");
    assert_eq!(reply["action"], json!("decision"));
    assert_eq!(reply["decision"]["status"], json!("answered_by_leader"));
    assert_eq!(reply["decision"]["answered_by"], json!("leader"));
    assert_eq!(reply["decision"]["answer_text"], json!("Use option A"));
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = worker.worker_id.clone();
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
        "replied worker resumes and completes"
    );
    let contexts = alpha.contexts();
    let resumed_contexts: Vec<_> = contexts
        .iter()
        .filter(|context| context.turn_id == worker.worker_id)
        .collect();
    assert_eq!(resumed_contexts.len(), 2, "worker ran two turns");
    assert_eq!(
        resumed_contexts[1].provider_session_id.as_deref(),
        Some(original_session.as_str()),
        "resumed decision turn reuses the original provider session"
    );
    assert_eq!(resumed_contexts[1].user_message.text, "Use option A");
    let worker_turns = rig
        .storage
        .list_agent_team_worker_turns(&worker.worker_id)
        .await
        .expect("worker turns");
    assert_eq!(
        worker_turns.iter().map(|turn| turn.ordinal).max(),
        Some(2),
        "decision reply appends turn ordinal 2: {worker_turns:?}"
    );
    assert!(
        worker_turns
            .iter()
            .any(|turn| turn.ordinal == 2 && turn.user_message.text == "Use option A")
    );
    let events = rig
        .storage
        .list_agent_team_worker_events(&worker.worker_id)
        .await
        .expect("worker events");
    assert!(
        events.iter().any(|event| {
            event.kind == AgentTeamWorkerEventKind::DecisionAnswered
                && event.summary == "Use option A"
                && event
                    .payload
                    .as_ref()
                    .and_then(|payload| payload.get("answered_by"))
                    == Some(&json!("leader"))
        }),
        "leader reply records DecisionAnswered with answered_by=leader: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == AgentTeamWorkerEventKind::LeaderReply),
        "leader decision reply must not duplicate a LeaderReply event: {events:?}"
    );
    let events_after = rig
        .storage
        .list_agent_team_worker_events(&worker.worker_id)
        .await
        .expect("worker events");
    assert!(events_after.iter().any(|event| {
        event.kind == AgentTeamWorkerEventKind::DecisionRequested
            && event.summary == "Choose an API shape"
    }));
    let decisions = rig
        .storage
        .list_agent_team_worker_decisions(&worker.worker_id)
        .await
        .expect("worker decisions");
    assert_eq!(
        decisions[0].status,
        AgentTeamWorkerDecisionStatus::AnsweredByLeader
    );
    assert_eq!(decisions[0].answered_by.as_deref(), Some("leader"));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn reply_worker_routes_terminal_followup_and_running_steer() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(MockTurnScript::default());
    let response = rig
        .submit(
            "spawn-terminal-reply",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "finish then follow up",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let terminal_worker = spawn_result(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&terminal_worker.worker_id),
            Duration::from_secs(5),
        )
        .await
        .expect("worker completes");
    assert_eq!(finished[0].status, AgentTeamWorkerStatus::Completed);

    alpha.queue_turn(MockTurnScript::default());
    let followup = rig
        .handle
        .reply_agent_team_worker(
            rig.thread_id.clone(),
            terminal_worker.short_id.clone(),
            "please continue".to_owned(),
            None,
            None,
            true,
        )
        .await
        .expect("terminal worker reply routes to follow-up");
    assert_eq!(followup["action"], json!("followup"));
    assert!(followup["decision"].is_null());
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = terminal_worker.worker_id.clone();
            async move {
                let turns = storage
                    .list_agent_team_worker_turns(&worker_id)
                    .await
                    .unwrap_or_default();
                turns.iter().any(|turn| turn.ordinal == 2)
                    && storage
                        .get_agent_team_worker(&worker_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::Completed)
            }
        })
        .await,
        "follow-up turn finishes"
    );

    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let running_response = rig
        .submit(
            "spawn-running-reply",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "stay running for steer",
                )],
            ),
        )
        .await;
    assert_eq!(running_response.status, CommandStatus::Accepted);
    let running_worker = spawn_result(&running_response).workers.remove(0);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = running_worker.worker_id.clone();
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
    let steer = rig
        .handle
        .reply_agent_team_worker(
            rig.thread_id.clone(),
            running_worker.worker_id.clone(),
            "keep going".to_owned(),
            None,
            None,
            true,
        )
        .await
        .expect("running worker reply routes to steer");
    assert_eq!(steer["action"], json!("steer"));
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move {
                alpha
                    .steer_inputs()
                    .iter()
                    .any(|input| input.text == "keep going")
            }
        })
        .await,
        "steer reaches the provider"
    );
    let cancelled = rig
        .submit(
            "cancel-steered-worker",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: running_worker.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn cancelling_waiting_decision_worker_clears_pending_decisions() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    alpha.queue_turn(MockTurnScript {
        start_delay: Some(Duration::from_millis(400)),
        ..Default::default()
    });
    let response = rig
        .submit(
            "spawn-cancel-waiting",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("implementer"),
                    Some("alpha"),
                    Some("m"),
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                    "cancel a waiting decision",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_result(&response).workers.remove(0);
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.contexts().is_empty() }
        })
        .await
    );
    rig.handle
        .request_agent_team_worker_decision(
            &worker.worker_id,
            "Cancel me?",
            vec!["yes".to_owned()],
            None,
            None,
        )
        .await
        .expect("decision request");
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = worker.worker_id.clone();
            async move {
                storage
                    .get_agent_team_worker(&worker_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::WaitingDecision)
            }
        })
        .await,
        "worker enters WaitingDecision"
    );
    let cancelled = rig
        .submit(
            "cancel-waiting-decision",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: worker.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted, "{cancelled:?}");
    let stored = rig
        .storage
        .get_agent_team_worker(&worker.worker_id)
        .await
        .expect("worker lookup")
        .expect("worker row");
    assert_eq!(stored.status, AgentTeamWorkerStatus::Cancelled);
    assert!(stored.pending_decision.is_none());
    let decisions = rig
        .storage
        .list_agent_team_worker_decisions(&worker.worker_id)
        .await
        .expect("worker decisions");
    assert_eq!(
        decisions[0].status,
        AgentTeamWorkerDecisionStatus::Cancelled
    );
    assert!(decisions[0].resolved_at.is_some());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn directions_are_slugified_deduplicated_and_write_scopes_conflict_validated() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;

    let mut first = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::ReadOnly),
        "first direction",
    );
    first.direction = Some("Auth API".to_owned());
    let mut second = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::ReadOnly),
        "second direction",
    );
    second.direction = Some("Auth API".to_owned());
    let directions = rig
        .submit(
            "spawn-direction-dedupe",
            spawn_command(&rig.thread_id, vec![first, second]),
        )
        .await;
    assert_eq!(directions.status, CommandStatus::Accepted, "{directions:?}");
    let workers = spawn_result(&directions).workers;
    assert_eq!(workers[0].direction.as_deref(), Some("auth-api"));
    assert_eq!(workers[1].direction.as_deref(), Some("auth-api-2"));

    let mut scope_one = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::AutoWrite),
        "write one",
    );
    scope_one.task_packet.write_scope = vec!["crates/x".to_owned()];
    scope_one.isolation_mode = Some(AgentTeamIsolationMode::SharedWrite);
    let mut scope_two = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::AutoWrite),
        "write two",
    );
    scope_two.task_packet.write_scope = vec!["./crates/x/sub/".to_owned()];
    let conflict = rig
        .submit(
            "spawn-scope-conflict-batch",
            spawn_command(&rig.thread_id, vec![scope_one, scope_two]),
        )
        .await;
    assert_eq!(conflict.status, CommandStatus::Rejected, "{conflict:?}");
    let error = conflict.error.expect("conflict error");
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(error.message.contains("write_scope"), "{}", error.message);
    assert!(error.message.contains("crates/x"), "{}", error.message);
    assert!(error.message.contains("crates/x/sub"), "{}", error.message);

    let mut multi_a = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::AutoWrite),
        "multi writer a",
    );
    multi_a.task_packet.write_scope = vec!["crates/a".to_owned()];
    multi_a.isolation_mode = Some(AgentTeamIsolationMode::SharedWrite);
    let mut multi_b = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::AutoWrite),
        "multi writer b",
    );
    multi_b.task_packet.write_scope = vec!["crates/b".to_owned()];
    multi_b.isolation_mode = Some(AgentTeamIsolationMode::SharedWrite);
    let multi = rig
        .submit(
            "spawn-multi-writer-isolation",
            spawn_command(&rig.thread_id, vec![multi_a, multi_b]),
        )
        .await;
    assert_eq!(multi.status, CommandStatus::Accepted, "{multi:?}");
    let multi_workers = spawn_result(&multi).workers;
    for worker in &multi_workers {
        assert_eq!(
            worker.isolation_mode,
            AgentTeamIsolationMode::IsolatedWorktree,
            "concurrent writers must be forced into isolated worktrees: {worker:?}"
        );
    }
    let multi_ids: Vec<String> = multi_workers
        .iter()
        .map(|worker| worker.worker_id.clone())
        .collect();
    rig.handle
        .wait_agent_team_workers(&rig.thread_id, &multi_ids, Duration::from_secs(5))
        .await
        .expect("multi writers finish");

    let mut single = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::AutoWrite),
        "single writer",
    );
    single.task_packet.write_scope = vec!["crates/c".to_owned()];
    single.isolation_mode = Some(AgentTeamIsolationMode::SharedWrite);
    let single_response = rig
        .submit(
            "spawn-single-writer-shared",
            spawn_command(&rig.thread_id, vec![single]),
        )
        .await;
    assert_eq!(
        single_response.status,
        CommandStatus::Accepted,
        "{single_response:?}"
    );
    let single_worker = spawn_result(&single_response).workers.remove(0);
    assert_eq!(
        single_worker.isolation_mode,
        AgentTeamIsolationMode::SharedWrite
    );
    let _ = rig
        .handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&single_worker.worker_id),
            Duration::from_secs(5),
        )
        .await;

    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let mut active = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::AutoWrite),
        "active auth writer",
    );
    active.direction = Some("auth-api".to_owned());
    active.task_packet.write_scope = vec!["crates/auth".to_owned()];
    let active_response = rig
        .submit(
            "spawn-active-writer",
            spawn_command(&rig.thread_id, vec![active]),
        )
        .await;
    assert_eq!(
        active_response.status,
        CommandStatus::Accepted,
        "{active_response:?}"
    );
    let active_worker = spawn_result(&active_response).workers.remove(0);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let worker_id = active_worker.worker_id.clone();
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
        "active writer should be running"
    );
    let mut overlapping = target(
        Some("implementer"),
        Some("alpha"),
        Some("m"),
        Some(AgentTeamPermissionPolicy::AutoWrite),
        "overlapping writer",
    );
    overlapping.task_packet.write_scope = vec!["crates/auth/session".to_owned()];
    let rejected = rig
        .submit(
            "spawn-overlapping-active-writer",
            spawn_command(&rig.thread_id, vec![overlapping]),
        )
        .await;
    assert_eq!(rejected.status, CommandStatus::Rejected, "{rejected:?}");
    let error = rejected.error.expect("overlap error");
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(error.message.contains("write_scope"), "{}", error.message);
    assert!(error.message.contains("crates/auth"), "{}", error.message);
    assert!(
        error.message.contains("crates/auth/session"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("implementer/auth-api"),
        "conflict message must identify the conflicting worker: {}",
        error.message
    );
    let cancelled = rig
        .submit(
            "cancel-active-writer",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: active_worker.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn promoting_a_thread_with_history_injects_handoff_brief_and_starts_orchestrator_delivery() {
    let alpha = provider();
    alpha.queue_turn(report_script(
        "Initial discussion conclusion about crates/braid-core/src/lib.rs.\n\
         **Status**: done\n**Summary**: settled on in-place promotion\n\
         **Evidence**: inspected crates/braid-core/src/lib.rs\n**Open items**: none\nVERDICT: done",
    ));
    alpha.queue_turn(report_script(
        "Scout mapped the repository\n\n**Status**: done\n**Summary**: mapped crates\n\
         **Evidence**: `rg --files crates` listed sources\n**Open items**: none\nVERDICT: done",
    ));
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;

    let submitted = rig
        .submit(
            "history-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "Discuss how to build the orchestrator feature in crates/braid-core/src/lib.rs"
                        .to_owned(),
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
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                storage
                    .list_turns(&thread_id)
                    .await
                    .map(|turns| {
                        turns
                            .iter()
                            .any(|turn| turn.status == TurnStatus::Completed)
                    })
                    .unwrap_or(false)
            }
        })
        .await,
        "seed history turn should complete"
    );

    let completed_turn_id = rig
        .storage
        .list_turns(&rig.thread_id)
        .await
        .expect("turns")
        .into_iter()
        .find(|turn| turn.status == TurnStatus::Completed)
        .expect("seed history turn")
        .turn_id;
    let promoted = rig
        .submit(
            "promote-with-history",
            Command::ThreadPromoteToOrchestrator(ThreadPromoteToOrchestratorParams {
                thread_id: rig.thread_id.clone(),
                provider: Some("alpha".to_owned()),
                model: Some("model-a".to_owned()),
                reasoning_effort: None,
                message: None,
                start_workflow: None,
            }),
        )
        .await;
    assert_eq!(promoted.status, CommandStatus::Accepted, "{promoted:?}");
    let result: ThreadPromoteToOrchestratorResult =
        serde_json::from_value(promoted.data).expect("promote result");
    assert_eq!(result.thread.team_mode, ThreadTeamMode::Orchestrator);
    assert_eq!(result.thread.provider, "alpha");
    assert_eq!(result.thread.model, "model-a");
    assert_eq!(result.thread.provider_session_id, None);
    assert_eq!(
        result
            .thread
            .promoted_to_orchestrator_after_turn_id
            .as_deref(),
        Some(completed_turn_id.as_str()),
        "promotion must anchor the thread after its last completed turn"
    );
    assert_eq!(result.thread.promoted_discussion_rounds, Some(1));
    let stored_thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread read")
        .expect("thread exists");
    assert_eq!(
        stored_thread
            .promoted_to_orchestrator_after_turn_id
            .as_deref(),
        Some(completed_turn_id.as_str())
    );
    assert_eq!(stored_thread.promoted_discussion_rounds, Some(1));
    let run = result.playbook_run.expect("orchestrator-delivery run");
    assert_eq!(run.playbook_id, "orchestrator-delivery");
    assert_eq!(run.current_stage_index, 0);
    let found = wait_until(|| {
        let alpha = alpha.clone();
        async move {
            alpha.contexts().iter().any(|context| {
                context
                    .user_message
                    .text
                    .contains("Conversation Handoff Brief")
                    && context
                        .user_message
                        .text
                        .contains("crates/braid-core/src/lib.rs")
                    && context
                        .session_instructions
                        .as_deref()
                        .is_some_and(|instructions| {
                            instructions
                                .contains(braid_core::ports::ORCHESTRATOR_LEADER_INSTRUCTIONS)
                        })
            })
        }
    })
    .await;
    assert!(
        found,
        "promoted main-session turn must carry the handoff brief and orchestrator leader instructions"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_first_message_starts_workflow_once_and_spawns_research_scout() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;

    let mode = rig
        .submit(
            "set-orchestrator-before-first-message",
            Command::ThreadSetTeamMode(ThreadSetTeamModeParams {
                thread_id: rig.thread_id.clone(),
                mode: ThreadTeamMode::Orchestrator,
            }),
        )
        .await;
    assert_eq!(mode.status, CommandStatus::Accepted, "{mode:?}");

    let goal_text = "Build the orchestrator delivery workflow in crates/braid-core/src/lib.rs";
    let submitted = rig
        .submit(
            "first-orchestrator-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: goal_text.to_owned(),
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
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");

    let runs = rig
        .storage
        .list_agent_team_playbook_runs(&rig.thread_id)
        .await
        .expect("playbook runs");
    assert_eq!(
        runs.len(),
        1,
        "the first orchestrator message must start exactly one workflow run"
    );
    assert_eq!(runs[0].playbook_id, "orchestrator-delivery");
    assert_eq!(
        runs[0].status,
        AgentTeamPlaybookRunStatus::Running,
        "the started workflow must be active"
    );
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    assert_eq!(
        workers.len(),
        1,
        "research stage must spawn one scout worker"
    );
    assert_eq!(workers[0].agent_id.as_deref(), Some("scout"));
    assert_eq!(workers[0].stage_id.as_deref(), Some("research"));
    assert!(
        workers[0].task_packet.goal.contains(goal_text),
        "workflow goal must carry the submitted message: {}",
        workers[0].task_packet.goal
    );

    let run_id = runs[0].playbook_run_id.as_str();
    let scout_worker_id = workers[0].worker_id.as_str();
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move {
                alpha
                    .contexts()
                    .iter()
                    .any(|context| !context.agent_team_leaf)
            }
        })
        .await,
        "orchestrator main-session turn should start"
    );
    let main_context = alpha
        .contexts()
        .into_iter()
        .find(|context| !context.agent_team_leaf)
        .expect("orchestrator main-session context");
    let bootstrap = &main_context.user_message.text;
    assert!(
        bootstrap.contains("[Braid Host Workflow Bootstrap]"),
        "first main-session turn must carry the host workflow bootstrap: {bootstrap}"
    );
    assert!(
        bootstrap.contains(run_id),
        "bootstrap must name the started playbook run id `{run_id}`: {bootstrap}"
    );
    assert!(
        bootstrap.contains(scout_worker_id),
        "bootstrap must name the Stage 1 scout worker id `{scout_worker_id}`: {bootstrap}"
    );
    for needle in [
        "agent_team_wait",
        "agent_team_workflow_submit_plan",
        "plan_confirm",
        "Never skip research",
        "directly edit code",
        "direction `research`",
        "question",
        "ask_user",
        "plan confirmation card",
    ] {
        assert!(
            bootstrap.contains(needle),
            "bootstrap must contain `{needle}`: {bootstrap}"
        );
    }
    assert!(
        alpha
            .contexts()
            .iter()
            .any(|context| context.agent_team_leaf && context.turn_id == scout_worker_id),
        "Stage 1 scout worker turn should start"
    );

    let second = rig
        .submit(
            "second-message-while-workflow-active",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "Keep going while the workflow is active".to_owned(),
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
        )
        .await;
    assert_eq!(second.status, CommandStatus::Accepted, "{second:?}");
    let queued_turn_id = second.data["queued_turn_id"]
        .as_str()
        .expect("second message queues behind the active first turn")
        .to_owned();
    let queued_turn = rig
        .storage
        .get_turn(&queued_turn_id)
        .await
        .expect("queued turn read")
        .expect("queued turn exists");
    assert!(
        queued_turn
            .user_message
            .text
            .contains("Keep going while the workflow is active")
    );
    assert!(
        !queued_turn
            .user_message
            .text
            .contains("[Braid Host Workflow Bootstrap]")
            && !queued_turn.user_message.text.contains(run_id),
        "a follow-up message must not repeat the one-shot bootstrap: {}",
        queued_turn.user_message.text
    );
    let runs_after = rig
        .storage
        .list_agent_team_playbook_runs(&rig.thread_id)
        .await
        .expect("playbook runs after second message");
    assert_eq!(
        runs_after.len(),
        1,
        "an active orchestrator-delivery run must never be duplicated by another message"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_main_turn_is_permission_clamped_without_clamping_dispatched_implementer() {
    let alpha = provider();
    for _ in 0..3 {
        alpha.queue_turn(MockTurnScript {
            hold_until_cancel: true,
            ..Default::default()
        });
    }
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;

    let mode = rig
        .submit(
            "set-orchestrator-full-access",
            Command::ThreadSetTeamMode(ThreadSetTeamModeParams {
                thread_id: rig.thread_id.clone(),
                mode: ThreadTeamMode::Orchestrator,
            }),
        )
        .await;
    assert_eq!(mode.status, CommandStatus::Accepted, "{mode:?}");

    let submitted = rig
        .submit(
            "full-access-orchestrator-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "Coordinate the orchestrator delivery in crates/braid-core/src/lib.rs"
                        .to_owned(),
                    attachments: Vec::new(),
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: Some(PermissionMode::FullAccess),
                interaction_mode: None,
            }),
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let main_turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("main turn id")
        .to_owned();
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            let main_turn_id = main_turn_id.clone();
            async move {
                alpha
                    .contexts()
                    .iter()
                    .any(|context| context.turn_id == main_turn_id)
            }
        })
        .await,
        "orchestrator main-session turn should start"
    );
    let main_context = alpha
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == main_turn_id)
        .expect("orchestrator main-session context");
    assert_eq!(
        main_context.permission_mode,
        PermissionMode::Supervised,
        "a full-access orchestrator main turn must still be clamped to read-only orchestration"
    );
    assert_eq!(main_context.thread_id, rig.thread_id);
    assert!(!main_context.agent_team_leaf);
    assert_eq!(main_context.agent_team_run_id, None);
    assert_eq!(main_context.agent_team_depth, 0);
    assert!(!main_context.agent_team_can_delegate);
    assert_eq!(main_context.agent_team_max_child_depth, 0);
    assert!(
        !main_context
            .env
            .iter()
            .any(|(key, _)| key == "BRAID_AGENT_TEAM_LEAF")
    );
    assert!(
        main_context
            .session_instructions
            .as_deref()
            .is_some_and(|instructions| {
                instructions.contains(braid_core::ports::ORCHESTRATOR_LEADER_INSTRUCTIONS)
            }),
        "clamping the main turn must not drop the Orchestrator Leader instructions"
    );

    let stored_thread = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread exists");
    assert_eq!(
        stored_thread.permission_mode,
        PermissionMode::FullAccess,
        "clamping the main turn must not rewrite the stored thread permission mode"
    );

    let spawned = rig
        .submit(
            "spawn-full-access-implementer",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    Some("implementer"),
                    Some("alpha"),
                    Some("m"),
                    None,
                    "implement the approved change in an isolated worktree",
                )],
            ),
        )
        .await;
    assert_eq!(spawned.status, CommandStatus::Accepted, "{spawned:?}");
    let implementer = spawn_result(&spawned).workers.remove(0);
    assert_eq!(
        implementer.permission_policy,
        AgentTeamPermissionPolicy::FullAccess,
        "implementer workers must inherit full_access from the full-access session thread"
    );
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            let worker_id = implementer.worker_id.clone();
            async move {
                alpha
                    .contexts()
                    .iter()
                    .any(|context| context.turn_id == worker_id)
            }
        })
        .await,
        "dispatched implementer turn should start"
    );
    let implementer_context = alpha
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == implementer.worker_id)
        .expect("implementer context");
    assert_eq!(
        implementer_context.permission_mode,
        PermissionMode::FullAccess,
        "worker permission mapping must not inherit the orchestrator main-session clamp"
    );
    assert!(implementer_context.agent_team_leaf);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_submit_locks_to_profile_routing_and_honors_explicit_overrides() {
    let alpha = provider();
    let beta = named_provider("beta");
    let rig = Rig::new(
        tempfile::tempdir().expect("tempdir"),
        vec![alpha.clone(), beta.clone()],
    )
    .await;

    let upsert = rig
        .submit(
            "upsert-orchestrator-profile",
            Command::AgentTeamAgentUpsert(AgentTeamAgentUpsertParams {
                input: AgentTeamAgentUpsertInput {
                    agent_id: "orchestrator".to_owned(),
                    provider: Some("beta".to_owned()),
                    model: Some("model-orch".to_owned()),
                    reasoning_effort: Some("high".to_owned()),
                    ..AgentTeamAgentUpsertInput::default()
                },
            }),
        )
        .await;
    assert_eq!(upsert.status, CommandStatus::Accepted, "{upsert:?}");
    let scout_upsert = rig
        .submit(
            "upsert-scout-profile",
            Command::AgentTeamAgentUpsert(AgentTeamAgentUpsertParams {
                input: AgentTeamAgentUpsertInput {
                    agent_id: "scout".to_owned(),
                    provider: Some("alpha".to_owned()),
                    model: Some("model-a".to_owned()),
                    ..AgentTeamAgentUpsertInput::default()
                },
            }),
        )
        .await;
    assert_eq!(
        scout_upsert.status,
        CommandStatus::Accepted,
        "{scout_upsert:?}"
    );
    alpha.queue_turn(report_script(
        "Scout mapped the repository\n\n**Status**: done\n**Summary**: mapped crates\n\
         **Evidence**: `rg --files crates` listed sources\n**Open items**: none\nVERDICT: done",
    ));
    // mode, so a later submit with no routing fields exercises the orchestrator profile lock.
    let promoted = rig
        .submit(
            "promote-with-standard-routing",
            Command::ThreadPromoteToOrchestrator(ThreadPromoteToOrchestratorParams {
                thread_id: rig.thread_id.clone(),
                provider: Some("alpha".to_owned()),
                model: Some("model-a".to_owned()),
                reasoning_effort: Some("low".to_owned()),
                message: None,
                start_workflow: Some(false),
            }),
        )
        .await;
    assert_eq!(promoted.status, CommandStatus::Accepted, "{promoted:?}");
    let promoted_result: ThreadPromoteToOrchestratorResult =
        serde_json::from_value(promoted.data).expect("promote result");
    assert_eq!(promoted_result.thread.provider, "alpha");
    assert_eq!(promoted_result.thread.model, "model-a");
    assert_eq!(
        promoted_result
            .thread
            .promoted_to_orchestrator_after_turn_id,
        None
    );
    assert_eq!(promoted_result.thread.promoted_discussion_rounds, None);
    assert!(promoted_result.playbook_run.is_none());

    let submitted = rig
        .submit(
            "orchestrator-profile-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "Deliver the orchestrator feature".to_owned(),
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
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let first_turn_id = submitted.data["turn_id"]
        .as_str()
        .expect("first dispatch turn id")
        .to_owned();
    let first_turn = rig
        .storage
        .get_turn(&first_turn_id)
        .await
        .expect("turn read")
        .expect("turn exists");
    assert_eq!(first_turn.provider, "beta");
    assert_eq!(first_turn.model, "model-orch");
    assert_eq!(first_turn.reasoning_effort.as_deref(), Some("high"));
    let thread_after = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread read")
        .expect("thread exists");
    assert_eq!(thread_after.provider, "beta");
    assert_eq!(thread_after.model, "model-orch");
    assert_eq!(thread_after.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(
        rig.storage
            .list_agent_team_playbook_runs(&rig.thread_id)
            .await
            .expect("runs")
            .len(),
        1,
        "submit without an active run must start orchestrator-delivery"
    );

    let settled = wait_until(|| {
        let storage = rig.storage.clone();
        let thread_id = rig.thread_id.clone();
        async move {
            let Ok(Some(thread)) = storage.get_thread(&thread_id).await else {
                return false;
            };
            if thread.status != ThreadStatus::Idle {
                return false;
            }
            let Ok(runs) = storage.list_agent_team_playbook_runs(&thread_id).await else {
                return false;
            };
            if !runs
                .iter()
                .any(|run| run.status == AgentTeamPlaybookRunStatus::WaitingGate)
            {
                return false;
            }
            let Ok(turns) = storage.list_turns(&thread_id).await else {
                return false;
            };
            !turns.is_empty()
                && turns.iter().all(|turn| {
                    !matches!(
                        turn.status,
                        TurnStatus::Queued
                            | TurnStatus::Preparing
                            | TurnStatus::Running
                            | TurnStatus::WaitingApproval
                    )
                })
        }
    })
    .await;
    assert!(
        settled,
        "research progression should settle the orchestrator thread at the plan gate"
    );

    let explicit = rig
        .submit(
            "explicit-routing-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "Use explicit routing for this message".to_owned(),
                    attachments: Vec::new(),
                },
                dispatch_mode: DispatchMode::StartImmediately,
                delivery_intent: DeliveryIntent::Auto,
                provider: Some("alpha".to_owned()),
                model: Some("model-a".to_owned()),
                reasoning_effort: Some("low".to_owned()),
                permission_mode: None,
                interaction_mode: None,
            }),
        )
        .await;
    assert_eq!(explicit.status, CommandStatus::Accepted, "{explicit:?}");
    let explicit_turn_id = explicit.data["turn_id"]
        .as_str()
        .expect("explicit dispatch turn id")
        .to_owned();
    let explicit_turn = rig
        .storage
        .get_turn(&explicit_turn_id)
        .await
        .expect("explicit turn read")
        .expect("explicit turn exists");
    assert_eq!(explicit_turn.provider, "alpha");
    assert_eq!(explicit_turn.model, "model-a");
    assert_eq!(explicit_turn.reasoning_effort.as_deref(), Some("low"));
    let thread_explicit = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread read")
        .expect("thread exists");
    assert_eq!(thread_explicit.provider, "alpha");
    assert_eq!(thread_explicit.model, "model-a");
    assert_eq!(thread_explicit.reasoning_effort.as_deref(), Some("low"));
    assert_eq!(
        rig.storage
            .list_agent_team_playbook_runs(&rig.thread_id)
            .await
            .expect("runs after explicit message")
            .len(),
        1,
        "explicit routing submit must not duplicate the active workflow run"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn forked_thread_inherits_team_mode_but_not_promotion_anchors() {
    let alpha = Arc::new(MockProvider::new(
        "alpha",
        ProviderCapabilities {
            supports_session_fork: true,
            ..ProviderCapabilities::default()
        },
    ));
    alpha.queue_turn(report_script(
        "Discussion finished.\n**Status**: done\n**Summary**: ready to promote\n\
         **Evidence**: inspected crates/braid-core/src/lib.rs\n**Open items**: none\nVERDICT: done",
    ));
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;

    let submitted = rig
        .submit(
            "fork-source-message",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "Discuss the orchestrator feature".to_owned(),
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
        )
        .await;
    assert_eq!(submitted.status, CommandStatus::Accepted, "{submitted:?}");
    let idle = wait_until(|| {
        let storage = rig.storage.clone();
        let thread_id = rig.thread_id.clone();
        async move {
            let Ok(Some(thread)) = storage.get_thread(&thread_id).await else {
                return false;
            };
            if thread.status != ThreadStatus::Idle {
                return false;
            }
            storage
                .list_turns(&thread_id)
                .await
                .map(|turns| {
                    turns
                        .iter()
                        .any(|turn| turn.status == TurnStatus::Completed)
                })
                .unwrap_or(false)
        }
    })
    .await;
    assert!(idle, "source turn should complete before promotion");

    let promoted = rig
        .submit(
            "promote-before-fork",
            Command::ThreadPromoteToOrchestrator(ThreadPromoteToOrchestratorParams {
                thread_id: rig.thread_id.clone(),
                provider: Some("alpha".to_owned()),
                model: Some("model-a".to_owned()),
                reasoning_effort: None,
                message: None,
                start_workflow: Some(false),
            }),
        )
        .await;
    assert_eq!(promoted.status, CommandStatus::Accepted, "{promoted:?}");
    let promoted_result: ThreadPromoteToOrchestratorResult =
        serde_json::from_value(promoted.data).expect("promote result");
    let source_anchor = promoted_result
        .thread
        .promoted_to_orchestrator_after_turn_id
        .clone()
        .expect("promotion anchor turn id");
    assert_eq!(promoted_result.thread.promoted_discussion_rounds, Some(1));

    let forked = rig
        .submit(
            "fork-promoted-thread",
            Command::ThreadFork {
                thread_id: rig.thread_id.clone(),
            },
        )
        .await;
    assert_eq!(forked.status, CommandStatus::Accepted, "{forked:?}");
    let target_id = forked.data["thread_id"]
        .as_str()
        .expect("fork target id")
        .to_owned();
    let target = rig
        .storage
        .get_thread(&target_id)
        .await
        .expect("target thread read")
        .expect("target thread exists");
    assert_eq!(target.team_mode, ThreadTeamMode::Orchestrator);
    assert_eq!(
        target.forked_from_thread_id.as_deref(),
        Some(rig.thread_id.as_str())
    );
    assert_eq!(target.promoted_to_orchestrator_after_turn_id, None);
    assert_eq!(target.promoted_discussion_rounds, None);
    let source = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("source thread read")
        .expect("source thread exists");
    assert_eq!(
        source.promoted_to_orchestrator_after_turn_id.as_deref(),
        Some(source_anchor.as_str())
    );
    assert_eq!(source.promoted_discussion_rounds, Some(1));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_full_access_manual_dispatch_inherits_full_access_for_all_roles() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    rig.set_max_concurrency(8).await;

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
    rig.storage
        .execute_write(&format!(
            "UPDATE proj_threads SET permission_mode = 'full_access' WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("set thread full access");

    let mut workers = Vec::new();
    for role in ["scout", "implementer", "reviewer", "orchestrator"] {
        alpha.queue_turn(MockTurnScript::default());
        let response = rig
            .submit(
                &format!("spawn-full-access-{role}"),
                spawn_command(
                    &rig.thread_id,
                    vec![target(
                        Some(role),
                        Some("alpha"),
                        Some("model-a"),
                        None,
                        &format!("{role} inherits full access under orchestrator mode"),
                    )],
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
        let worker = spawn_result(&response).workers.remove(0);
        assert_eq!(
            worker.permission_policy,
            AgentTeamPermissionPolicy::FullAccess,
            "{role} must inherit full_access from the FullAccess thread"
        );
        workers.push(worker);
    }

    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(stored.permission_mode, PermissionMode::FullAccess);
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 4 }
        })
        .await,
        "all four role worker turns should start"
    );
    let contexts = alpha.contexts();
    for worker in &workers {
        let context = contexts
            .iter()
            .find(|context| context.turn_id == worker.worker_id)
            .expect("worker turn context");
        assert_eq!(
            context.permission_mode,
            PermissionMode::FullAccess,
            "{} worker must run with FullAccess",
            worker.agent_id.as_deref().unwrap_or("manual")
        );
    }
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn leader_mcp_cannot_downgrade_full_access_thread_or_worker() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    rig.set_max_concurrency(8).await;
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

    alpha.queue_turn(MockTurnScript::default());
    let first = rig
        .submit(
            "spawn-full-access-first",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: rig.thread_id.clone(),
                parent_turn_id: None,
                trigger_source: AgentTeamTriggerSource::LeadMcp,
                permission_mode: Some(PermissionMode::FullAccess),
                targets: vec![target(
                    Some("scout"),
                    Some("alpha"),
                    Some("model-a"),
                    None,
                    "first full-access worker",
                )],
            }),
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted, "{first:?}");
    let first_worker = spawn_result(&first).workers.remove(0);

    alpha.queue_turn(MockTurnScript::default());
    let downgraded = rig
        .submit(
            "spawn-supervised-from-leader-mcp",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: rig.thread_id.clone(),
                parent_turn_id: None,
                trigger_source: AgentTeamTriggerSource::LeadMcp,
                permission_mode: Some(PermissionMode::Supervised),
                targets: vec![target(
                    Some("implementer"),
                    Some("alpha"),
                    Some("model-a"),
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                    "leader MCP attempted downgrade",
                )],
            }),
        )
        .await;
    assert_eq!(downgraded.status, CommandStatus::Accepted, "{downgraded:?}");
    let second_worker = spawn_result(&downgraded).workers.remove(0);
    assert_eq!(
        second_worker.permission_policy,
        AgentTeamPermissionPolicy::FullAccess,
        "a Leader MCP read_only request must not downgrade a FullAccess thread worker"
    );

    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(
        stored.permission_mode,
        PermissionMode::FullAccess,
        "Leader MCP permission_mode supervised must not rewrite the FullAccess thread"
    );
    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { alpha.contexts().len() >= 2 }
        })
        .await,
        "both workers should start"
    );
    let contexts = alpha.contexts();
    for worker_id in [&first_worker.worker_id, &second_worker.worker_id] {
        let context = contexts
            .iter()
            .find(|context| context.turn_id == *worker_id)
            .expect("worker context");
        assert_eq!(context.permission_mode, PermissionMode::FullAccess);
    }
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_leader_auto_approves_agent_team_tool_and_keeps_thread_running() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![approval_request_event(
            "req-agent-team-tool",
            ApprovalKind::ToolApproval,
            Some("braid-browser_agent_team_workflow_submit_plan"),
            json!({"action": "braid-browser_agent_team_workflow_submit_plan"}),
        )],
        await_approval: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    seed_orchestrator_full_access_thread(&rig).await;
    let _ = submit_main_message(&rig, "submit-agent-team-tool", "submit the plan").await;

    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.approval_decisions().is_empty() }
        })
        .await,
        "provider should receive an automatic approval decision"
    );
    let decisions = alpha.approval_decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, ApprovalOutcome::Approved);
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    assert!(
        pending.is_empty(),
        "auto-approved leader tool must not create a pending approval card"
    );
    let persisted = rig
        .storage
        .read_string_column(&format!(
            "SELECT approval_id FROM proj_approvals WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("approval query");
    assert!(
        persisted.is_empty(),
        "auto-approved leader tool must not insert proj_approvals"
    );
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(
        stored.status,
        ThreadStatus::Working,
        "thread must stay working instead of waiting_approval"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_leader_auto_approves_wrapped_antigravity_agent_team_tool_and_keeps_thread_running()
 {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![approval_request_event(
            "req-wrapped-agent-team-tool",
            ApprovalKind::ToolApproval,
            Some("call_mcp_tool"),
            json!({
                "toolCall": {
                    "name": "call_mcp_tool",
                    "rawInput": {
                        "ServerName": "braid-browser",
                        "ToolName": "agent_team_wait",
                        "Arguments": {"worker_id": "w1"}
                    }
                }
            }),
        )],
        await_approval: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    seed_orchestrator_full_access_thread(&rig).await;
    let _ = submit_main_message(
        &rig,
        "submit-wrapped-agent-team-tool",
        "wait for the worker",
    )
    .await;

    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.approval_decisions().is_empty() }
        })
        .await,
        "provider should receive an automatic approval decision for the wrapped tool"
    );
    let decisions = alpha.approval_decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, ApprovalOutcome::Approved);
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    assert!(
        pending.is_empty(),
        "auto-approved wrapped leader tool must not create a pending approval card"
    );
    let persisted = rig
        .storage
        .read_string_column(&format!(
            "SELECT approval_id FROM proj_approvals WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("approval query");
    assert!(
        persisted.is_empty(),
        "auto-approved wrapped leader tool must not insert proj_approvals"
    );
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(
        stored.status,
        ThreadStatus::Working,
        "thread must stay working instead of waiting_approval"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_leader_auto_denies_wrapped_antigravity_browser_tool_without_pending_approval()
{
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![approval_request_event(
            "req-wrapped-browser-tool",
            ApprovalKind::ToolApproval,
            Some("call_mcp_tool"),
            json!({
                "toolCall": {
                    "name": "call_mcp_tool",
                    "rawInput": {
                        "ServerName": "braid-browser",
                        "ToolName": "browser_act",
                        "Arguments": {"kind": "click"}
                    }
                }
            }),
        )],
        await_approval: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    seed_orchestrator_full_access_thread(&rig).await;
    let _ = submit_main_message(&rig, "submit-wrapped-browser-tool", "click the page").await;

    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.approval_decisions().is_empty() }
        })
        .await,
        "provider should receive an automatic denial decision for the wrapped browser tool"
    );
    let decisions = alpha.approval_decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, ApprovalOutcome::Denied);
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    assert!(
        pending.is_empty(),
        "auto-denied wrapped leader tool must not create a pending approval card"
    );
    let persisted = rig
        .storage
        .read_string_column(&format!(
            "SELECT approval_id FROM proj_approvals WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("approval query");
    assert!(
        persisted.is_empty(),
        "auto-denied wrapped leader tool must not insert proj_approvals"
    );
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_ne!(stored.status, ThreadStatus::WaitingApproval);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_leader_auto_denies_file_change_without_pending_approval() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![approval_request_event(
            "req-edit-tool",
            ApprovalKind::ToolApproval,
            Some("edit"),
            json!({"action": "edit", "filePath": "src/lib.rs"}),
        )],
        await_approval: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    seed_orchestrator_full_access_thread(&rig).await;
    let _ = submit_main_message(&rig, "submit-edit-tool", "edit the source file").await;

    assert!(
        wait_until(|| {
            let alpha = alpha.clone();
            async move { !alpha.approval_decisions().is_empty() }
        })
        .await,
        "provider should receive an automatic denial decision"
    );
    let decisions = alpha.approval_decisions();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, ApprovalOutcome::Denied);
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    assert!(
        pending.is_empty(),
        "auto-denied leader tool must not create a pending approval card"
    );
    let persisted = rig
        .storage
        .read_string_column(&format!(
            "SELECT approval_id FROM proj_approvals WHERE thread_id = '{}'",
            rig.thread_id
        ))
        .await
        .expect("approval query");
    assert!(
        persisted.is_empty(),
        "auto-denied leader tool must not insert proj_approvals"
    );
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_ne!(stored.status, ThreadStatus::WaitingApproval);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn orchestrator_full_access_user_input_question_stays_manual() {
    let alpha = provider();
    alpha.queue_turn(MockTurnScript {
        events: vec![approval_request_event(
            "req-user-question",
            ApprovalKind::UserInputQuestion,
            None,
            json!({"questions": [{"id": "choose", "options": ["option-a", "option-b"]}]}),
        )],
        await_approval: true,
        hold_until_cancel: true,
        ..Default::default()
    });
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    seed_orchestrator_full_access_thread(&rig).await;
    let _ = submit_main_message(&rig, "submit-user-question", "ask the operator").await;

    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                !storage
                    .list_pending_approvals(&thread_id)
                    .await
                    .unwrap_or_default()
                    .is_empty()
            }
        })
        .await,
        "user input question should still create a pending human approval"
    );
    let pending = rig
        .storage
        .list_pending_approvals(&rig.thread_id)
        .await
        .expect("pending approvals");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, ApprovalKind::UserInputQuestion);
    assert!(alpha.approval_decisions().is_empty());
    let stored = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(stored.status, ThreadStatus::WaitingApproval);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn supervised_standard_and_orchestrator_leader_tools_stay_manual() {
    for orchestrator in [false, true] {
        let alpha = provider();
        alpha.queue_turn(MockTurnScript {
            events: vec![approval_request_event(
                "req-manual-tool",
                ApprovalKind::ToolApproval,
                Some("braid-browser_agent_team_workflow_submit_plan"),
                json!({"action": "braid-browser_agent_team_workflow_submit_plan"}),
            )],
            await_approval: true,
            hold_until_cancel: true,
            ..Default::default()
        });
        let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
        if orchestrator {
            let mode = rig
                .submit(
                    "set-orchestrator-supervised",
                    Command::ThreadSetTeamMode(ThreadSetTeamModeParams {
                        thread_id: rig.thread_id.clone(),
                        mode: ThreadTeamMode::Orchestrator,
                    }),
                )
                .await;
            assert_eq!(mode.status, CommandStatus::Accepted, "{mode:?}");
            rig.storage
                .insert_agent_team_playbook_run(&AgentTeamPlaybookRun {
                    playbook_run_id: "prun-active-manual-test".to_owned(),
                    thread_id: rig.thread_id.clone(),
                    playbook_id: "orchestrator-delivery".to_owned(),
                    status: AgentTeamPlaybookRunStatus::Running,
                    current_stage_index: 0,
                    stages: Vec::new(),
                    review_round: 0,
                    review_rounds_limit: 2,
                    started_at: 1,
                    updated_at: 1,
                    completed_at: None,
                })
                .await
                .expect("seed active orchestrator run");
        }
        let _ = submit_main_message(&rig, "submit-supervised", "coordinate").await;
        assert!(
            wait_until(|| {
                let storage = rig.storage.clone();
                let thread_id = rig.thread_id.clone();
                async move {
                    !storage
                        .list_pending_approvals(&thread_id)
                        .await
                        .unwrap_or_default()
                        .is_empty()
                }
            })
            .await,
            "supervised mode should keep a human approval card (orchestrator={orchestrator})"
        );
        let pending = rig
            .storage
            .list_pending_approvals(&rig.thread_id)
            .await
            .expect("pending approvals");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].kind, ApprovalKind::ToolApproval);
        assert!(
            alpha.approval_decisions().is_empty(),
            "supervised mode must never auto-resolve a tool approval (orchestrator={orchestrator})"
        );
        let stored = rig
            .storage
            .get_thread(&rig.thread_id)
            .await
            .expect("thread lookup")
            .expect("thread");
        assert_eq!(stored.status, ThreadStatus::WaitingApproval);
        rig.handle.shutdown().await;
    }
}
