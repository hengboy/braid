//! Runtime integration tests for collaborative child runs (U3).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, PortError, ProviderAdapter, ProviderRegistry,
    WorktreeCheckout, WorktreeFinishOutcome, WorktreeFinishRequest, WorktreeMergeOutcome,
    WorktreeMergeRequest, WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::collab::{
    CollabIsolationMode, CollabItemKind, CollabPermissionPolicy, CollabRunStatus, CollabRunSummary,
    CollabTaskPacket, CollabTriggerSource, CollabWorktreeMergeState,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    InteractionMode, PermissionMode, ServerEvent,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    CollabPolicyUpdateParams, CollabRunCancelParams, CollabRunFollowupParams,
    CollabRunHandoffParams, CollabRunHistoryParams, CollabRunHistoryResult, CollabRunRetryParams,
    CollabRunSpawnParams, CollabRunSpawnResult, CollabRunSpawnTarget, CollabRunSteerParams,
    Command, CommandEnvelope, CommandStatus, ThreadCreateParams,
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
        let branch_name = if let Some(run_id) = request
            .thread_id
            .strip_prefix(braid_core::ports::COLLAB_WORKTREE_ID_PREFIX)
        {
            format!("braid/collab-{run_id}")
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
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(providers.clone()));
        let ports = RuntimePorts {
            git: Arc::new(MemoryGit {
                root: dir.path().join("worktrees"),
            }),
            ..RuntimePorts::default()
        };
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs,
            RuntimeConfig::default(),
            ports,
        )
        .await
        .expect("runtime should spawn");
        let root = dir.path().join("repo");
        std::fs::create_dir_all(&root).expect("project root");
        let project_id = storage
            .create_project("Collab Runtime", root.to_str().expect("root path"), "main")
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
                    title: "Collab Parent".to_owned(),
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

    async fn set_max_concurrency(&self, max_concurrency: u32) {
        let response = self
            .submit(
                "cmd-policy",
                Command::CollabPolicyUpdate(CollabPolicyUpdateParams {
                    thread_id: self.thread_id.clone(),
                    max_concurrency: Some(max_concurrency),
                    auto_merge_if_clean: None,
                    review_rounds_limit: None,
                }),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
    }
}

fn target(
    role_id: Option<&str>,
    provider_id: Option<&str>,
    model: Option<&str>,
    permission: Option<CollabPermissionPolicy>,
    goal: &str,
) -> CollabRunSpawnTarget {
    CollabRunSpawnTarget {
        role_id: role_id.map(str::to_owned),
        provider: provider_id.map(str::to_owned),
        model: model.map(str::to_owned),
        reasoning_effort: None,
        permission_policy: permission,
        title: None,
        task_packet: CollabTaskPacket {
            goal: goal.to_owned(),
            read_scope: vec!["crates/braid-core".to_owned()],
            write_scope: Vec::new(),
            anchor_refs: Vec::new(),
            verify_commands: Vec::new(),
            expected_verdict: Some("done".to_owned()),
        },
    }
}

fn spawn_command(thread_id: &str, targets: Vec<CollabRunSpawnTarget>) -> Command {
    Command::CollabRunSpawn(CollabRunSpawnParams {
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        trigger_source: CollabTriggerSource::LeadMcp,
        targets,
    })
}

fn spawn_result(response: &braid_protocol::rpc::CommandResponse) -> CollabRunSpawnResult {
    serde_json::from_value(response.data.clone()).expect("spawn result")
}

fn gated_script() -> MockTurnScript {
    MockTurnScript {
        gate_start: true,
        ..Default::default()
    }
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
    let runs = spawn_result(&response).runs;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].provider, "beta");
    assert_eq!(runs[1].provider, "alpha");
    assert_eq!(runs[0].status, CollabRunStatus::Preparing);
    assert_eq!(runs[1].status, CollabRunStatus::Preparing);

    alpha.release_start();
    beta.release_start();
    let run_ids: Vec<String> = runs.iter().map(|run| run.run_id.clone()).collect();
    let finished = rig
        .handle
        .wait_collab_runs(&rig.thread_id, &run_ids, Duration::from_secs(5))
        .await
        .expect("runs should finish");
    assert!(
        finished
            .iter()
            .all(|run| run.status == CollabRunStatus::Completed)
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
        .find(|context| context.turn_id == runs[0].run_id)
        .expect("beta worker context");
    let alpha_context = alpha
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == runs[1].run_id)
        .expect("alpha worker context");
    for context in [&beta_context, &alpha_context] {
        assert!(context.collab_leaf);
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
                .contains(&("BRAID_COLLAB_LEAF".to_owned(), "1".to_owned()))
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
                        Some(CollabPermissionPolicy::ReadOnly),
                        "one",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(CollabPermissionPolicy::ReadOnly),
                        "two",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(CollabPermissionPolicy::ReadOnly),
                        "three",
                    ),
                ],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let runs = spawn_result(&response).runs;
    assert_eq!(runs[0].status, CollabRunStatus::Preparing);
    assert_eq!(runs[1].status, CollabRunStatus::Queued);
    assert_eq!(runs[2].status, CollabRunStatus::Queued);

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
            Command::CollabRunSteer(CollabRunSteerParams {
                thread_id: rig.thread_id.clone(),
                run_id: runs[0].run_id.clone(),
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
            Command::CollabRunCancel(CollabRunCancelParams {
                thread_id: rig.thread_id.clone(),
                run_id: runs[0].run_id.clone(),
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
        .get_collab_run(&runs[1].run_id)
        .await
        .expect("lookup")
        .expect("run");
    assert!(matches!(
        second.status,
        CollabRunStatus::Preparing | CollabRunStatus::Running
    ));
    let third = rig
        .storage
        .get_collab_run(&runs[2].run_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(third.status, CollabRunStatus::Queued);

    let cancel_second = rig
        .submit(
            "cancel-two",
            Command::CollabRunCancel(CollabRunCancelParams {
                thread_id: rig.thread_id.clone(),
                run_id: runs[1].run_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancel_second.status, CommandStatus::Accepted);
    let completed = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            &[runs[2].run_id.clone()],
            Duration::from_secs(5),
        )
        .await
        .expect("third run completes");
    assert_eq!(completed[0].status, CollabRunStatus::Completed);

    let started_turn_ids: Vec<String> = alpha
        .contexts()
        .into_iter()
        .map(|context| context.turn_id)
        .collect();
    assert_eq!(
        started_turn_ids,
        vec![
            runs[0].run_id.clone(),
            runs[1].run_id.clone(),
            runs[2].run_id.clone()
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
    let run = spawn_result(&response).runs.remove(0);
    let finished = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            std::slice::from_ref(&run.run_id),
            Duration::from_secs(5),
        )
        .await
        .expect("guardrail run finishes");
    assert_eq!(finished[0].status, CollabRunStatus::Completed);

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
    let collab_approval_count = rig
        .storage
        .read_string_column(&format!(
            "SELECT approval_id FROM proj_approvals WHERE collab_run_id = '{}'",
            run.run_id
        ))
        .await
        .expect("approval query");
    assert!(collab_approval_count.is_empty());
    let (items, _) = rig
        .storage
        .list_collab_items(&run.run_id, 0, 100)
        .await
        .expect("history");
    assert!(
        items
            .iter()
            .any(|item| item.kind == CollabItemKind::GuardrailBlocked)
    );
    let event = recv_matching_event(&mut rx, |event| {
        matches!(
            event,
            ServerEvent::CollabGuardrailBlocked { run_id, .. } if run_id == &run.run_id
        )
    })
    .await;
    assert!(matches!(event, ServerEvent::CollabGuardrailBlocked { .. }));

    let context = alpha.contexts().remove(0);
    assert_eq!(context.permission_mode, PermissionMode::Supervised);
    assert!(context.collab_leaf);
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
    let run = spawn_result(&response).runs.remove(0);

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
        pending[0].collab_run_id.as_deref(),
        Some(run.run_id.as_str())
    );
    let waiting = rig
        .storage
        .get_collab_run(&run.run_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(waiting.status, CollabRunStatus::WaitingApproval);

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
        .wait_collab_runs(
            &rig.thread_id,
            std::slice::from_ref(&run.run_id),
            Duration::from_secs(5),
        )
        .await
        .expect("approved run finishes");
    assert_eq!(finished[0].status, CollabRunStatus::Completed);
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
        ServerEvent::CollabRunUpdated { run } if run.run_id == finished[0].run_id && run.status == CollabRunStatus::Completed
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
                    Some(CollabPermissionPolicy::ReadOnly),
                    "inspect code",
                )],
            ),
        )
        .await;
    let run = spawn_result(&response).runs.remove(0);
    let completed = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            std::slice::from_ref(&run.run_id),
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
            Command::CollabRunFollowup(CollabRunFollowupParams {
                thread_id: rig.thread_id.clone(),
                run_id: run.run_id.clone(),
                text: "please continue".to_owned(),
            }),
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Accepted);
    let followup_done = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            std::slice::from_ref(&run.run_id),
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
            Command::CollabRunHistory(CollabRunHistoryParams {
                thread_id: rig.thread_id.clone(),
                run_id: run.run_id.clone(),
                after_sequence: 0,
                limit: Some(100),
            }),
        )
        .await;
    assert_eq!(history.status, CommandStatus::Accepted);
    let history: CollabRunHistoryResult =
        serde_json::from_value(history.data).expect("history result");
    assert!(history
        .items
        .iter()
        .any(|item| item.kind == CollabItemKind::UserFollowup && item.text == "please continue"));

    let handoff = rig
        .submit(
            "handoff-run",
            Command::CollabRunHandoff(CollabRunHandoffParams {
                thread_id: rig.thread_id.clone(),
                run_id: run.run_id.clone(),
                note: Some("ready for lead".to_owned()),
            }),
        )
        .await;
    assert_eq!(handoff.status, CommandStatus::Accepted);
    assert_eq!(handoff.data["summarized_to_lead"], json!(true));
    let handed = rig
        .storage
        .get_collab_run(&run.run_id)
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
            Command::CollabRunRetry(CollabRunRetryParams {
                thread_id: rig.thread_id.clone(),
                run_id: run.run_id.clone(),
                provider: Some("beta".to_owned()),
                model: Some("beta-m".to_owned()),
                reasoning_effort: Some("high".to_owned()),
            }),
        )
        .await;
    assert_eq!(retry.status, CommandStatus::Accepted);
    let retried = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            std::slice::from_ref(&run.run_id),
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
    assert_eq!(beta_context.turn_id, run.run_id);
    assert_eq!(beta_context.provider_session_id, None);
    assert_eq!(beta_context.model, "beta-m");
    assert_eq!(beta_context.reasoning_effort.as_deref(), Some("high"));
    assert!(beta_context.collab_leaf);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn review_rounds_limit_rejects_third_reviewer_with_review_budget_exhausted() {
    let alpha = provider();
    let rig = Rig::new(tempfile::tempdir().expect("tempdir"), vec![alpha.clone()]).await;
    let updated = rig
        .submit(
            "set-review-limit",
            Command::CollabPolicyUpdate(CollabPolicyUpdateParams {
                thread_id: rig.thread_id.clone(),
                max_concurrency: None,
                auto_merge_if_clean: None,
                review_rounds_limit: Some(2),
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
    let first_run = spawn_result(&first).runs.remove(0);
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
    let second_run = spawn_result(&second).runs.remove(0);
    assert_eq!(second_run.review_round, 2);
    let finished = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            &[first_run.run_id.clone(), second_run.run_id.clone()],
            Duration::from_secs(5),
        )
        .await
        .expect("review rounds complete");
    assert!(
        finished
            .iter()
            .all(|run| run.status == CollabRunStatus::Completed)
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
        .list_collab_runs(&rig.thread_id)
        .await
        .expect("runs");
    assert_eq!(runs.len(), 2);
    let policy = rig
        .storage
        .get_thread_collab_policy(&rig.thread_id)
        .await
        .expect("policy");
    assert_eq!(policy.review_rounds_used, 2);
    assert_eq!(policy.review_rounds_limit, 2);
    rig.handle.shutdown().await;
}

fn seeded_run(
    run_id: &str,
    thread_id: &str,
    workspace_id: &str,
    status: CollabRunStatus,
) -> CollabRunSummary {
    CollabRunSummary {
        run_id: run_id.to_owned(),
        parent_thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        trigger_source: CollabTriggerSource::LeadMcp,
        role_id: Some("scout".to_owned()),
        title: "Seeded".to_owned(),
        provider: "alpha".to_owned(),
        provider_session_id: Some("sess-keep".to_owned()),
        model: "m".to_owned(),
        reasoning_effort: None,
        permission_policy: CollabPermissionPolicy::ReadOnly,
        isolation_mode: CollabIsolationMode::SharedRead,
        workspace_id: workspace_id.to_owned(),
        worktree_branch: None,
        worktree_merge_state: CollabWorktreeMergeState::None,
        merge_conflict: None,
        task_packet: CollabTaskPacket {
            goal: "seeded".to_owned(),
            ..Default::default()
        },
        status,
        verdict: None,
        result_summary: None,
        error_code: None,
        error_message: None,
        usage: None,
        changed_files: Vec::new(),
        review_round: 0,
        summarized_to_lead: false,
        item_count: 0,
        last_sequence: 0,
        created_at: 100,
        started_at: None,
        finished_at: None,
    }
}

#[tokio::test]
async fn startup_reconcile_archive_cascade_and_wait_collab_runs() {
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
        CollabRunStatus::Running,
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
        CollabRunStatus::Queued,
    );
    let archived_queued = seeded_run(
        "run-archived-queued",
        "archived-reconcile-thread",
        &workspace_id,
        CollabRunStatus::Queued,
    );
    storage
        .insert_collab_run(&active)
        .await
        .expect("active run");
    storage
        .insert_collab_run(&queued)
        .await
        .expect("queued run");
    storage
        .insert_collab_run(&archived_queued)
        .await
        .expect("archived queued run");
    storage
        .execute_write(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, collab_run_id, kind, status, request_json, created_at) \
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
        .get_collab_run("run-active")
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(reconciled.status, CollabRunStatus::Interrupted);
    assert_eq!(
        reconciled.provider_session_id.as_deref(),
        Some("sess-keep"),
        "reconcile must preserve the resumable provider session"
    );
    assert!(reconciled.finished_at.is_some());
    let scheduled = reconcile_handle
        .wait_collab_runs(
            "reconcile-thread",
            &["run-queued".to_owned()],
            Duration::from_secs(5),
        )
        .await
        .expect("queued run should be scheduled after startup reconcile");
    assert_eq!(scheduled[0].status, CollabRunStatus::Completed);
    assert!(
        reconcile_alpha
            .contexts()
            .iter()
            .any(|context| context.turn_id == "run-queued"),
        "the queued unarchived collab run must reach the provider"
    );
    let archived_still_queued = storage
        .get_collab_run("run-archived-queued")
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(
        archived_still_queued.status,
        CollabRunStatus::Queued,
        "archived threads must not wake queued collab runs at startup"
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
                    Some(CollabPermissionPolicy::ReadOnly),
                    "quick",
                )],
            ),
        )
        .await;
    let wait_run = spawn_result(&waited).runs.remove(0);
    let waited_runs = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            std::slice::from_ref(&wait_run.run_id),
            Duration::from_secs(5),
        )
        .await
        .expect("wait returns");
    assert_eq!(waited_runs.len(), 1);
    assert_eq!(waited_runs[0].status, CollabRunStatus::Completed);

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
                        Some(CollabPermissionPolicy::ReadOnly),
                        "active",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(CollabPermissionPolicy::ReadOnly),
                        "queued",
                    ),
                ],
            ),
        )
        .await;
    let archive_runs = spawn_result(&spawned).runs;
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
            .get_collab_run(&run.run_id)
            .await
            .expect("lookup")
            .expect("run");
        assert_eq!(cancelled.status, CollabRunStatus::Cancelled);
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
                        Some(CollabPermissionPolicy::ReadOnly),
                        "read-only guardrail",
                    )],
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let run = spawn_result(&response).runs.remove(0);
        let finished = rig
            .handle
            .wait_collab_runs(
                &rig.thread_id,
                std::slice::from_ref(&run.run_id),
                Duration::from_secs(5),
            )
            .await
            .expect("blocked run finishes");
        assert_eq!(finished[0].status, CollabRunStatus::Completed);
        let (items, _) = rig
            .storage
            .list_collab_items(&run.run_id, 0, 100)
            .await
            .expect("history");
        assert!(
            items
                .iter()
                .any(|item| item.kind == CollabItemKind::GuardrailBlocked),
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
                        Some(CollabPermissionPolicy::ReadOnly),
                        "read-only allowed",
                    )],
                ),
            )
            .await;
        assert_eq!(response.status, CommandStatus::Accepted);
        let run = spawn_result(&response).runs.remove(0);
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
        assert_eq!(approval.collab_run_id.as_deref(), Some(run.run_id.as_str()));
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
            .wait_collab_runs(
                &rig.thread_id,
                std::slice::from_ref(&run.run_id),
                Duration::from_secs(5),
            )
            .await
            .expect("allowed run finishes");
        assert_eq!(finished[0].status, CollabRunStatus::Completed);
        let (items, _) = rig
            .storage
            .list_collab_items(&run.run_id, 0, 100)
            .await
            .expect("history");
        assert!(
            items
                .iter()
                .all(|item| item.kind != CollabItemKind::GuardrailBlocked),
            "read-only command `{command}` must not be blocked"
        );
    }
    assert_eq!(alpha.approval_decisions().len(), blocked_commands.len() + 2);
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
                        Some(CollabPermissionPolicy::ReadOnly),
                        "hold one",
                    ),
                    target(
                        None,
                        Some("alpha"),
                        Some("m"),
                        Some(CollabPermissionPolicy::ReadOnly),
                        "hold two",
                    ),
                ],
            ),
        )
        .await;
    assert_eq!(active.status, CommandStatus::Accepted);
    let active_runs = spawn_result(&active).runs;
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
                    Some(CollabPermissionPolicy::AutoWrite),
                    "queued writer one",
                )],
            ),
        )
        .await;
    assert_eq!(first.status, CommandStatus::Accepted);
    let first_run = spawn_result(&first).runs.remove(0);
    assert_eq!(first_run.status, CollabRunStatus::Queued);
    assert_eq!(first_run.isolation_mode, CollabIsolationMode::SharedWrite);

    let second = rig
        .submit(
            "spawn-queued-auto-write-2",
            spawn_command(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    Some("m"),
                    Some(CollabPermissionPolicy::AutoWrite),
                    "queued writer two",
                )],
            ),
        )
        .await;
    assert_eq!(second.status, CommandStatus::Accepted);
    let second_run = spawn_result(&second).runs.remove(0);
    assert_eq!(second_run.status, CollabRunStatus::Queued);
    assert_eq!(
        second_run.isolation_mode,
        CollabIsolationMode::IsolatedWorktree,
        "a queued sibling write must force the next AutoWrite target into isolation"
    );

    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(MockTurnScript::default());
    for (index, run) in active_runs.iter().enumerate() {
        let cancelled = rig
            .submit(
                &format!("cancel-slot-{index}"),
                Command::CollabRunCancel(CollabRunCancelParams {
                    thread_id: rig.thread_id.clone(),
                    run_id: run.run_id.clone(),
                }),
            )
            .await;
        assert_eq!(cancelled.status, CommandStatus::Accepted);
    }
    let completed = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            &[first_run.run_id.clone(), second_run.run_id.clone()],
            Duration::from_secs(5),
        )
        .await
        .expect("queued auto writes finish");
    assert!(
        completed
            .iter()
            .all(|run| run.status == CollabRunStatus::Completed)
    );
    let shared_write_count = completed
        .iter()
        .filter(|run| run.isolation_mode == CollabIsolationMode::SharedWrite)
        .count();
    assert!(
        shared_write_count <= 1,
        "two promoted writers must never run as shared_write together: {completed:?}"
    );
    assert!(
        completed
            .iter()
            .any(|run| run.isolation_mode == CollabIsolationMode::IsolatedWorktree),
        "at least one queued writer must be isolated: {completed:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn archived_thread_rejects_collab_followup_and_retry() {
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
                    Some(CollabPermissionPolicy::ReadOnly),
                    "complete before archive",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).runs.remove(0);
    let completed = rig
        .handle
        .wait_collab_runs(
            &rig.thread_id,
            std::slice::from_ref(&run.run_id),
            Duration::from_secs(5),
        )
        .await
        .expect("initial run completes");
    assert_eq!(completed[0].status, CollabRunStatus::Completed);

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
            Command::CollabRunFollowup(CollabRunFollowupParams {
                thread_id: rig.thread_id.clone(),
                run_id: run.run_id.clone(),
                text: "continue".to_owned(),
            }),
        ))
        .await;
    let error = followup.expect_err("follow-up on archived thread must be rejected");
    assert!(
        matches!(
            error,
            CoreError::InvalidRequest(ref message)
                if message == "cannot resume collab run on archived thread"
        ),
        "unexpected error: {error:?}"
    );

    let retry = rig
        .handle
        .submit(envelope(
            "retry-archived",
            Command::CollabRunRetry(CollabRunRetryParams {
                thread_id: rig.thread_id.clone(),
                run_id: run.run_id.clone(),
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
                if message == "cannot resume collab run on archived thread"
        ),
        "unexpected error: {error:?}"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_delete_rejects_active_collab_runs() {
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
                    Some(CollabPermissionPolicy::ReadOnly),
                    "still running",
                )],
            ),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_result(&response).runs.remove(0);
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
        error.message.contains("collaborative"),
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
            Command::CollabRunCancel(CollabRunCancelParams {
                thread_id: rig.thread_id.clone(),
                run_id: run.run_id,
            }),
        )
        .await;
    rig.handle.shutdown().await;
}
