//! Route B Agent Worker structured turns, approval linkage, verification gate, changed files,
//! artifacts, review mount, handoff digest and heterogeneous routing coverage.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, NormalizedAgentEvent, PortError, ProviderRegistry,
    WorktreeFinishOutcome, WorktreeFinishRequest, WorktreeMergeOutcome, WorktreeMergeRequest,
    WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamPermissionPolicy, AgentTeamVerdict, AgentTeamWorkerEventKind,
    AgentTeamWorkerStatus, ThreadArtifactKind, ThreadArtifactSource,
};
use braid_protocol::domain::{
    ApprovalKind, ApprovalOutcome, InteractionMode, PermissionMode, ServerEvent, ToolCallMetadata,
    ToolCallStatus, ToolFileChange, TurnOrigin, TurnStatus, UserMessage,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    AgentTeamPolicyUpdateParams, AgentTeamWorkerCancelParams, AgentTeamWorkerFollowupParams,
    AgentTeamWorkerSpawnParams, AgentTeamWorkerSpawnResult, AgentTeamWorkerSpawnTarget,
    AgentTeamWorkerTurnsParams, AgentTeamWorkerTurnsResult, Command, CommandEnvelope,
    CommandStatus, MessageSubmitParams, ThreadArtifactListParams, ThreadArtifactListResult,
    ThreadArtifactUpsertParams, ThreadArtifactUpsertResult, ThreadCreateParams,
};
use serde_json::json;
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
    for _ in 0..800 {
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
    changed_files: Mutex<Vec<ToolFileChange>>,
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
        }
    }

    fn set_diff_stat(&self, stat: &str) {
        *self.diff_stat.lock().unwrap() = stat.to_owned();
    }

    fn set_changed_files(&self, files: Vec<ToolFileChange>) {
        *self.changed_files.lock().unwrap() = files;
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
    ) -> Result<Vec<ToolFileChange>, PortError> {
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
    project_id: String,
    git: Arc<FakeGit>,
}

impl Rig {
    async fn new(providers: Vec<Arc<MockProvider>>) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(providers.clone()));
        let git = Arc::new(FakeGit::new(dir.path().join("worktrees")));
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs,
            RuntimeConfig::default(),
            RuntimePorts {
                git: git.clone(),
                ..RuntimePorts::default()
            },
        )
        .await
        .expect("runtime spawn");
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let project_id = storage
            .create_project(
                "Agent Team Turns",
                project_root.to_str().expect("root path"),
                "main",
            )
            .await
            .expect("project")
            .project_id;
        let provider_id = providers
            .first()
            .map(|_| "alpha".to_owned())
            .unwrap_or_else(|| "alpha".to_owned());
        let response = handle
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: project_id.clone(),
                    title: "Turns Parent".to_owned(),
                    provider: provider_id,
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
        assert_eq!(response.status, CommandStatus::Accepted);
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
            .expect("policy update");
        assert_eq!(policy.status, CommandStatus::Accepted);
        Self {
            _dir: dir,
            storage,
            handle,
            thread_id,
            project_id,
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
}

fn provider(id: &'static str) -> Arc<MockProvider> {
    Arc::new(MockProvider::new(id, ProviderCapabilities::default()))
}

fn target(
    agent_id: Option<&str>,
    provider_id: Option<&str>,
    goal: &str,
    permission: Option<AgentTeamPermissionPolicy>,
) -> AgentTeamWorkerSpawnTarget {
    AgentTeamWorkerSpawnTarget {
        agent_id: agent_id.map(str::to_owned),
        provider: provider_id.map(str::to_owned),
        model: Some("m".to_owned()),
        reasoning_effort: None,
        permission_policy: permission,
        isolation_mode: None,
        title: None,
        auto_feedback: None,
        direction: None,
        stage_id: None,
        task_packet: braid_protocol::agent_team::AgentTeamTaskPacket {
            goal: goal.to_owned(),
            ..Default::default()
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
        trigger_source: braid_protocol::agent_team::AgentTeamTriggerSource::LeadMcp,
        permission_mode: None,
        targets,
    }
}

fn spawn_workers(response: &braid_protocol::rpc::CommandResponse) -> AgentTeamWorkerSpawnResult {
    serde_json::from_value(response.data.clone()).expect("spawn result")
}

async fn wait_worker(
    rig: &Rig,
    worker_id: &str,
) -> braid_protocol::agent_team::AgentTeamWorkerSummary {
    rig.handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&worker_id.to_owned()),
            Duration::from_secs(10),
        )
        .await
        .expect("worker terminal")
        .remove(0)
}

#[tokio::test]
async fn structured_turn_merges_segments_and_tools_with_usage() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "hel".to_owned(),
                segment_id: Some("s1".to_owned()),
            },
            NormalizedAgentEvent::TextDelta {
                text: "lo".to_owned(),
                segment_id: Some("s1".to_owned()),
            },
            NormalizedAgentEvent::ReasoningDelta {
                text: "think".to_owned(),
                segment_id: Some("r1".to_owned()),
            },
            NormalizedAgentEvent::TextDelta {
                text: " next".to_owned(),
                segment_id: Some("s2".to_owned()),
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "tc-1".to_owned(),
                name: "bash".to_owned(),
                input: json!({ "command": "echo hi" }),
            },
            NormalizedAgentEvent::ToolInput {
                tool_call_id: "tc-1".to_owned(),
                input: json!({ "command": "echo hi2" }),
            },
            NormalizedAgentEvent::ToolOutput {
                tool_call_id: "tc-1".to_owned(),
                chunk: "out".to_owned(),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "tc-1".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("out\n".to_owned()),
                exit_code: Some(0),
                metadata: Some(ToolCallMetadata {
                    files: vec![ToolFileChange {
                        path: "src/lib.rs".to_owned(),
                        additions: Some(3),
                        deletions: Some(1),
                        diff: None,
                        is_new: Some(false),
                        edit_count: Some(1),
                    }],
                    ..ToolCallMetadata::default()
                }),
            },
            NormalizedAgentEvent::TurnCompleted {
                usage: Some(braid_protocol::domain::TurnUsage {
                    input_tokens: 10,
                    output_tokens: 4,
                    total_tokens: 14,
                    cost_usd: Some(0.01),
                    generation_ms: Some(100),
                }),
            },
        ],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-turns",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    "inspect",
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                )],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_workers(&response).workers.remove(0);
    assert_eq!(worker.turn_count, 1);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(
        finished.usage.as_ref().map(|usage| usage.total_tokens),
        Some(14)
    );
    assert_eq!(
        finished
            .total_usage
            .as_ref()
            .map(|usage| usage.input_tokens),
        Some(10)
    );

    let turns = rig
        .storage
        .list_agent_team_worker_turns(&worker.worker_id)
        .await
        .expect("turns");
    assert_eq!(turns.len(), 1);
    let turn = &turns[0];
    assert_eq!(turn.ordinal, 1);
    assert_eq!(turn.status, TurnStatus::Completed);
    assert_eq!(turn.assistant_message.as_deref(), Some("hello\n\n next"));
    assert_eq!(turn.reasoning_summary.as_deref(), Some("think"));
    let text_items: Vec<_> = turn
        .items
        .iter()
        .filter(|item| item.kind == braid_protocol::domain::TurnItemKind::AssistantText)
        .collect();
    assert_eq!(text_items.len(), 2);
    assert_eq!(text_items[0].segment_id.as_deref(), Some("s1"));
    assert_eq!(text_items[0].text.as_deref(), Some("hello"));
    assert_eq!(text_items[1].segment_id.as_deref(), Some("s2"));
    assert_eq!(turn.tool_calls.len(), 1);
    let tool = &turn.tool_calls[0];
    assert_eq!(tool.tool_call_id, "tc-1");
    assert_eq!(tool.status, ToolCallStatus::Completed);
    assert_eq!(tool.exit_code, Some(0));
    assert_eq!(tool.output_preview.as_deref(), Some("out\n"));
    assert_eq!(tool.input.as_deref(), Some("echo hi2"));
    assert_eq!(tool.metadata.as_ref().map(|meta| meta.files.len()), Some(1));
    assert_eq!(
        turn.usage.as_ref().map(|usage| usage.total_tokens),
        Some(14)
    );

    // The legacy history projection keeps aggregated evidence instead of per-token items.
    let (items, _) = rig
        .storage
        .list_agent_team_worker_items(&worker.worker_id, 0, 100)
        .await
        .expect("items");
    assert!(items.iter().any(
        |item| item.kind == braid_protocol::agent_team::AgentTeamWorkerItemKind::AssistantText
    ));
    assert!(
        items
            .iter()
            .any(|item| item.kind == braid_protocol::agent_team::AgentTeamWorkerItemKind::ToolCall)
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn approval_and_child_approval_link_worker_turn_and_subagent() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::ApprovalRequested {
            request_id: "req-1".to_owned(),
            kind: ApprovalKind::ToolApproval,
            request: braid_protocol::domain::ApprovalRequest {
                tool_name: Some("Bash".to_owned()),
                command: Some("ls".to_owned()),
                payload: json!({}),
            },
        }],
        await_approval: true,
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::SubagentStarted {
                subagent_id: "child-9".to_owned(),
                parent_tool_call_id: None,
                title: "child".to_owned(),
                prompt: "explore".to_owned(),
                capabilities: braid_protocol::domain::SubagentCapabilities::default(),
            },
            NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id: "child-9".to_owned(),
                request_id: "req-child".to_owned(),
                kind: ApprovalKind::ToolApproval,
                request: braid_protocol::domain::ApprovalRequest {
                    tool_name: Some("Bash".to_owned()),
                    command: Some("ls".to_owned()),
                    payload: json!({}),
                },
            },
        ],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-approval",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(Some("scout"), Some("alpha"), "list", None)],
            )),
        )
        .await;
    let worker = spawn_workers(&response).workers.remove(0);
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
        .expect("pending");
    assert_eq!(
        pending[0].agent_team_worker_id.as_deref(),
        Some(worker.worker_id.as_str())
    );
    assert_eq!(pending[0].subagent_id, None);
    let turns = rig
        .submit(
            "turns-during-approval",
            Command::AgentTeamWorkerTurns(AgentTeamWorkerTurnsParams {
                thread_id: rig.thread_id.clone(),
                worker_id: worker.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(turns.status, CommandStatus::Accepted);
    let turns: AgentTeamWorkerTurnsResult =
        serde_json::from_value(turns.data).expect("turns result");
    assert!(turns.hot.is_some());
    assert_eq!(turns.turns.len(), 1);
    assert_eq!(turns.turns[0].status, TurnStatus::WaitingApproval);
    let worker_turn_ids = rig
        .storage
        .read_string_column(&format!(
            "SELECT worker_turn_id FROM proj_approvals WHERE approval_id = '{}'",
            pending[0].approval_id
        ))
        .await
        .expect("worker turn id");
    assert_eq!(worker_turn_ids, vec![turns.turns[0].turn_id.clone()]);

    let responded = rig
        .submit(
            "respond-approval",
            Command::ApprovalRespond {
                thread_id: rig.thread_id.clone(),
                approval_id: pending[0].approval_id.clone(),
                decision: braid_protocol::domain::ApprovalDecision {
                    outcome: ApprovalOutcome::Approved,
                    modified_input: None,
                    answer: None,
                    answers: None,
                    answers_grouped: None,
                },
                client_id: Some("test-client".to_owned()),
            },
        )
        .await;
    assert_eq!(responded.status, CommandStatus::Accepted);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);

    // A child approval keeps the subagent id and the owning worker turn id in storage.
    let response = rig
        .submit(
            "spawn-child-approval",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(Some("scout"), Some("alpha"), "child", None)],
            )),
        )
        .await;
    let child_worker = spawn_workers(&response).workers.remove(0);
    let child_finished = wait_worker(&rig, &child_worker.worker_id).await;
    assert_eq!(child_finished.status, AgentTeamWorkerStatus::Completed);
    let child_turns = rig
        .storage
        .list_agent_team_worker_turns(&child_worker.worker_id)
        .await
        .expect("child turns");
    let child_turn_id = child_turns[0].turn_id.clone();
    let rows = rig
        .storage
        .read_string_column(&format!(
            "SELECT subagent_id FROM proj_approvals \
             WHERE agent_team_worker_id = '{}'",
            child_worker.worker_id
        ))
        .await
        .expect("subagent rows");
    assert_eq!(rows, vec!["child-9".to_owned()]);
    let rows = rig
        .storage
        .read_string_column(&format!(
            "SELECT worker_turn_id FROM proj_approvals \
             WHERE agent_team_worker_id = '{}'",
            child_worker.worker_id
        ))
        .await
        .expect("worker turn rows");
    assert_eq!(rows, vec![child_turn_id]);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn followup_turns_accumulate_usage_and_auth_required_records_failure() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "first".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted {
                usage: Some(braid_protocol::domain::TurnUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    total_tokens: 15,
                    cost_usd: Some(0.01),
                    generation_ms: Some(50),
                }),
            },
        ],
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "second".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted {
                usage: Some(braid_protocol::domain::TurnUsage {
                    input_tokens: 4,
                    output_tokens: 2,
                    total_tokens: 6,
                    cost_usd: Some(0.02),
                    generation_ms: Some(30),
                }),
            },
        ],
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::AuthRequired {
            message: "token expired".to_owned(),
        }],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-usage",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(Some("scout"), Some("alpha"), "first task", None)],
            )),
        )
        .await;
    let worker = spawn_workers(&response).workers.remove(0);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(
        finished
            .total_usage
            .as_ref()
            .map(|usage| usage.total_tokens),
        Some(15)
    );

    let followup = rig
        .submit(
            "followup-usage",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: worker.worker_id.clone(),
                text: "again".to_owned(),
            }),
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Accepted);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    let total = finished.total_usage.clone().expect("total usage");
    assert_eq!(total.input_tokens, 14);
    assert_eq!(total.output_tokens, 7);
    assert_eq!(total.total_tokens, 21);
    assert!((total.cost_usd.expect("cost") - 0.03).abs() < 1e-9);
    assert_eq!(
        finished.usage.as_ref().map(|usage| usage.input_tokens),
        Some(4)
    );
    assert_eq!(finished.turn_count, 2);
    let contexts = alpha.contexts();
    assert_eq!(contexts[1].user_message.text, "again");
    let turns = rig
        .storage
        .list_agent_team_worker_turns(&worker.worker_id)
        .await
        .expect("turns");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].ordinal, 1);
    assert_eq!(turns[0].assistant_message.as_deref(), Some("first"));
    assert_eq!(turns[1].ordinal, 2);
    assert_eq!(turns[1].assistant_message.as_deref(), Some("second"));

    let response = rig
        .submit(
            "spawn-auth",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(Some("scout"), Some("alpha"), "auth task", None)],
            )),
        )
        .await;
    let auth_worker = spawn_workers(&response).workers.remove(0);
    let failed = wait_worker(&rig, &auth_worker.worker_id).await;
    assert_eq!(failed.status, AgentTeamWorkerStatus::Failed);
    assert_eq!(failed.error_code.as_deref(), Some("auth_required"));
    assert!(
        failed
            .error_message
            .as_deref()
            .is_some_and(|message| message.contains("token expired"))
    );
    let turns = rig
        .storage
        .list_agent_team_worker_turns(&auth_worker.worker_id)
        .await
        .expect("auth turns");
    assert!(turns[0].auth_required);
    assert_eq!(turns[0].status, TurnStatus::Failed);
    assert_eq!(turns[0].error_code.as_deref(), Some("auth_required"));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn verification_changed_files_artifact_and_review_mount() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "VERDICT: changes_requested".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "tc-edit".to_owned(),
                name: "edit".to_owned(),
                input: json!({ "path": "src/lib.rs" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "tc-edit".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("updated".to_owned()),
                exit_code: Some(0),
                metadata: Some(ToolCallMetadata {
                    files: vec![ToolFileChange {
                        path: "src/lib.rs".to_owned(),
                        additions: Some(1),
                        deletions: Some(0),
                        diff: None,
                        is_new: Some(false),
                        edit_count: Some(1),
                    }],
                    ..ToolCallMetadata::default()
                }),
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: complete_report("approved", "Edge case covered", "none").to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    rig.git.set_diff_stat(" src/lib.rs | 1 +");
    rig.git.set_changed_files(vec![ToolFileChange {
        path: "docs/report.md".to_owned(),
        additions: Some(2),
        deletions: Some(0),
        diff: None,
        is_new: Some(true),
        edit_count: None,
    }]);

    let mut implementer = target(Some("implementer"), Some("alpha"), "implement", None);
    implementer.task_packet.verify_commands =
        vec!["python3 -c \"print('x'*6000); import sys; sys.exit(3)\"".to_owned()];
    let response = rig
        .submit(
            "spawn-implementer",
            Command::AgentTeamWorkerSpawn(spawn_params(&rig.thread_id, vec![implementer])),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let implementer_worker = spawn_workers(&response).workers.remove(0);
    assert_eq!(
        implementer_worker.permission_policy,
        AgentTeamPermissionPolicy::IsolatedWrite
    );
    assert_eq!(
        implementer_worker.isolation_mode,
        AgentTeamIsolationMode::IsolatedWorktree
    );
    let finished = wait_worker(&rig, &implementer_worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::ChangesRequested));
    assert_eq!(finished.verification_results.len(), 1);
    let verification = &finished.verification_results[0];
    assert_eq!(verification.exit_code, Some(3));
    assert!(!verification.passed);
    assert!(verification.output_preview.len() <= 4096);
    assert!(verification.output_preview.contains("[truncated]"));
    assert!(
        finished
            .changed_files
            .iter()
            .any(|file| file.path == "docs/report.md")
    );
    assert!(
        finished
            .changed_files
            .iter()
            .any(|file| file.path == "src/lib.rs")
    );
    let artifacts = rig
        .submit(
            "list-artifacts",
            Command::ThreadArtifactList(ThreadArtifactListParams {
                thread_id: rig.thread_id.clone(),
            }),
        )
        .await;
    let artifacts: ThreadArtifactListResult =
        serde_json::from_value(artifacts.data).expect("artifacts");
    assert_eq!(artifacts.artifacts.len(), 1);
    let artifact = &artifacts.artifacts[0];
    assert_eq!(artifact.path, "docs/report.md");
    assert_eq!(artifact.source, ThreadArtifactSource::AgentWorker);
    assert_eq!(
        artifact.source_worker_id.as_deref(),
        Some(implementer_worker.worker_id.as_str())
    );
    assert_eq!(artifact.kind, ThreadArtifactKind::Report);

    let response = rig
        .submit(
            "spawn-reviewer",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(Some("reviewer"), None, "review the change", None)],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let reviewer = spawn_workers(&response).workers.remove(0);
    assert_eq!(
        reviewer.permission_policy,
        AgentTeamPermissionPolicy::ReadOnly
    );
    assert_eq!(
        reviewer.task_packet.workspace_from_worker_id.as_deref(),
        Some(implementer_worker.worker_id.as_str())
    );
    let reviewer_finished = wait_worker(&rig, &reviewer.worker_id).await;
    assert_eq!(reviewer_finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(reviewer_finished.verdict, Some(AgentTeamVerdict::Approved));
    let contexts = alpha.contexts();
    let review_context = contexts
        .iter()
        .find(|context| context.turn_id == reviewer.worker_id)
        .expect("reviewer context");
    assert_eq!(
        review_context.cwd.canonicalize().expect("review cwd"),
        rig.git.review_mount.canonicalize().expect("mount")
    );
    let instructions = review_context
        .session_instructions
        .as_deref()
        .expect("instructions");
    assert!(instructions.contains("src/lib.rs | 1 +"));
    assert!(instructions.contains("Read-only worktree mount"));
    assert_eq!(review_context.permission_mode, PermissionMode::Supervised);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn handoff_digest_delegation_record_and_heterogeneous_avoidance() {
    let alpha = provider("alpha");
    let beta = provider("beta");
    let gamma = provider("gamma");
    alpha.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::TextDelta {
            text: "recent consensus".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    });
    beta.queue_turn(MockTurnScript {
        events: vec![NormalizedAgentEvent::TextDelta {
            text: "upstream summary".to_owned(),
            segment_id: None,
        }],
        ..Default::default()
    });
    gamma.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: complete_report("approved", "reviewed with context", "none").to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone(), beta.clone(), gamma.clone()]).await;

    let main_submit = rig
        .submit(
            "main-turn",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "discuss the plan".to_owned(),
                    attachments: Vec::new(),
                },
                dispatch_mode: braid_protocol::domain::DispatchMode::StartImmediately,
                delivery_intent: braid_protocol::domain::DeliveryIntent::Auto,
                provider: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: None,
            }),
        )
        .await;
    assert_eq!(main_submit.status, CommandStatus::Accepted);
    assert!(
        wait_until(|| {
            let storage = rig.storage.clone();
            let thread_id = rig.thread_id.clone();
            async move {
                storage
                    .list_turns(&thread_id)
                    .await
                    .map(|turns| {
                        turns.iter().any(|turn| {
                            turn.assistant_message.as_deref() == Some("recent consensus")
                        })
                    })
                    .unwrap_or(false)
            }
        })
        .await
    );
    let main_turn_id = rig
        .storage
        .list_turns(&rig.thread_id)
        .await
        .expect("main turns")
        .into_iter()
        .find(|turn| turn.assistant_message.as_deref() == Some("recent consensus"))
        .expect("main turn")
        .turn_id;

    let artifact_response = rig
        .submit(
            "pinned-artifact",
            Command::ThreadArtifactUpsert(ThreadArtifactUpsertParams {
                thread_id: rig.thread_id.clone(),
                artifact_id: None,
                path: "docs/spec.md".to_owned(),
                title: "Spec".to_owned(),
                kind: ThreadArtifactKind::Spec,
                source: ThreadArtifactSource::Workspace,
                source_worker_id: None,
                pinned: true,
            }),
        )
        .await;
    assert_eq!(artifact_response.status, CommandStatus::Accepted);
    let artifact: ThreadArtifactUpsertResult =
        serde_json::from_value(artifact_response.data).expect("artifact");
    let artifact_id = artifact.artifact.artifact_id;

    let upstream_response = rig
        .submit(
            "spawn-upstream",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("beta"),
                    "explore upstream",
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                )],
            )),
        )
        .await;
    let upstream = spawn_workers(&upstream_response).workers.remove(0);
    assert_eq!(upstream.provider, "beta");
    let upstream_finished = wait_worker(&rig, &upstream.worker_id).await;
    assert_eq!(upstream_finished.status, AgentTeamWorkerStatus::Completed);

    let mut review_target = target(Some("reviewer"), None, "review with context", None);
    review_target
        .task_packet
        .upstream_worker_ids
        .push(upstream.worker_id.clone());
    let response = rig
        .submit(
            "spawn-review-context",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: rig.thread_id.clone(),
                parent_turn_id: Some(main_turn_id.clone()),
                trigger_source: braid_protocol::agent_team::AgentTeamTriggerSource::UserMention,
                permission_mode: None,
                targets: vec![review_target],
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let reviewer = spawn_workers(&response).workers.remove(0);
    assert_eq!(reviewer.provider, "gamma");
    let routing_note = reviewer.routing_note.clone().expect("routing note");
    assert!(routing_note.contains("beta"));
    assert!(routing_note.contains("alpha"));
    assert!(routing_note.contains("gamma"));
    assert!(reviewer.task_packet.artifact_refs.contains(&artifact_id));
    assert_eq!(
        reviewer.task_packet.parent_context_mode,
        braid_protocol::agent_team::AgentTeamParentContextMode::SummaryAndPinnedArtifacts
    );
    let digest = reviewer
        .task_packet
        .handoff_digest
        .as_deref()
        .expect("handoff digest");
    assert!(digest.contains("recent consensus"));
    assert!(digest.contains("docs/spec.md"));
    assert!(digest.contains(&upstream.worker_id));

    let turns = rig.storage.list_turns(&rig.thread_id).await.expect("turns");
    let delegation = turns
        .iter()
        .find(|turn| turn.user_message.text.contains("[Agent Team delegation]"))
        .expect("delegation record");
    assert_eq!(delegation.status, TurnStatus::Completed);
    assert_eq!(delegation.origin, Some(TurnOrigin::DelegationRecord));
    assert!(delegation.user_message.text.contains("@reviewer"));
    assert!(
        delegation
            .assistant_message
            .as_deref()
            .is_some_and(|summary| summary.contains(&reviewer.short_id))
    );

    let finished = wait_worker(&rig, &reviewer.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert!(finished.consumed_by_wait);
    assert!(finished.summarized_to_lead);
    assert_eq!(
        finished.routing_note.as_deref(),
        Some(routing_note.as_str())
    );
    let stored = rig
        .storage
        .get_agent_team_worker(&reviewer.worker_id)
        .await
        .expect("lookup")
        .expect("stored");
    assert_eq!(stored.routing_note.as_deref(), Some(routing_note.as_str()));
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.thread_id), 0, i64::MAX)
        .await
        .expect("events");
    assert!(events.iter().any(|entry| matches!(
        &entry.event,
        braid_protocol::domain::ServerEvent::AgentTeamWorkerUpdated { worker }
            if worker.worker_id == reviewer.worker_id
                && worker.routing_note.as_deref() == Some(routing_note.as_str())
    )));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn direct_delegation_record_derives_title_and_skips_completion_effects() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(vec![alpha.clone()]).await;
    let created = rig
        .submit(
            "direct-thread-create",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: rig.project_id.clone(),
                title: "New Thread".to_owned(),
                provider: "alpha".to_owned(),
                model: "m".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        )
        .await;
    assert_eq!(created.status, CommandStatus::Accepted);
    let thread_id = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let response = rig
        .submit(
            "direct-delegation-spawn",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: thread_id.clone(),
                parent_turn_id: None,
                trigger_source: braid_protocol::agent_team::AgentTeamTriggerSource::UserMention,
                permission_mode: None,
                targets: vec![target(
                    Some("scout"),
                    Some("alpha"),
                    "Inspect repository layout",
                    None,
                )],
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);

    let turns = rig.storage.list_turns(&thread_id).await.expect("turns");
    let delegation = turns
        .iter()
        .find(|turn| turn.user_message.text.contains("[Agent Team delegation]"))
        .expect("delegation record");
    assert_eq!(delegation.status, TurnStatus::Completed);
    assert_eq!(delegation.origin, Some(TurnOrigin::DelegationRecord));

    let thread = rig
        .storage
        .get_thread(&thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(thread.title, "Inspect repository layout");
    let events = rig
        .storage
        .events_after(&format!("thread:{thread_id}"), 0, i64::MAX)
        .await
        .expect("events");
    assert!(events.iter().any(|entry| matches!(
        &entry.event,
        ServerEvent::ThreadUpdated { thread } if thread.title == "Inspect repository layout"
    )));

    let completion_effects: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outbox_effects \
         WHERE effect_type IN ('gen_title', 'create_checkpoint', 'sync_pr') \
         AND payload_json LIKE ?",
    )
    .bind(format!("%{thread_id}%"))
    .fetch_one(rig.storage.read_pool())
    .await
    .expect("completion effect count");
    assert_eq!(
        completion_effects, 0,
        "a delegation record must not enqueue gen_title, create_checkpoint or sync_pr"
    );

    let worker = spawn_workers(&response).workers.remove(0);
    let finished = rig
        .handle
        .wait_agent_team_workers(
            &thread_id,
            std::slice::from_ref(&worker.worker_id),
            Duration::from_secs(10),
        )
        .await
        .expect("worker terminal")
        .remove(0);
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn review_mount_falls_back_to_source_workspace_when_port_is_unavailable() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(vec![alpha.clone()]).await;
    rig.git.set_changed_files(Vec::new());
    // Spawn a direct reviewer without an upstream worker: no mount is requested.
    let response = rig
        .submit(
            "spawn-review-readonly",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("reviewer"),
                    Some("alpha"),
                    "plain review",
                    None,
                )],
            )),
        )
        .await;
    let reviewer = spawn_workers(&response).workers.remove(0);
    assert_eq!(
        reviewer.permission_policy,
        AgentTeamPermissionPolicy::ReadOnly
    );
    assert_eq!(reviewer.isolation_mode, AgentTeamIsolationMode::SharedRead);
    assert!(reviewer.task_packet.workspace_from_worker_id.is_none());
    let finished = wait_worker(&rig, &reviewer.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn read_only_scout_reads_leave_changed_files_and_artifacts_empty() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: complete_report("done", "docs inspected", "none"),
                segment_id: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "tc-read".to_owned(),
                name: "read".to_owned(),
                input: json!({ "path": "docs/spec.md" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "tc-read".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("spec".to_owned()),
                exit_code: Some(0),
                metadata: Some(ToolCallMetadata {
                    files: vec![ToolFileChange {
                        path: "/private/tmp/live-repo/docs/spec.md".to_owned(),
                        additions: Some(1),
                        deletions: Some(0),
                        diff: None,
                        is_new: Some(true),
                        edit_count: Some(1),
                    }],
                    ..ToolCallMetadata::default()
                }),
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    rig.git.set_changed_files(Vec::new());
    let response = rig
        .submit(
            "spawn-read-scout",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(Some("scout"), Some("alpha"), "inspect docs", None)],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let scout = spawn_workers(&response).workers.remove(0);
    let finished = wait_worker(&rig, &scout.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert!(
        finished.changed_files.is_empty(),
        "read-only scout reads must not become changed_files: {:?}",
        finished.changed_files
    );
    let artifacts = rig
        .submit(
            "list-artifacts-read-scout",
            Command::ThreadArtifactList(ThreadArtifactListParams {
                thread_id: rig.thread_id.clone(),
            }),
        )
        .await;
    let artifacts: ThreadArtifactListResult =
        serde_json::from_value(artifacts.data).expect("artifacts");
    assert!(
        artifacts.artifacts.is_empty(),
        "read-only scout reads must not create artifacts: {:?}",
        artifacts.artifacts
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn blank_edit_paths_are_filtered_from_changed_files() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: complete_report("done", "math edited", "none"),
                segment_id: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "tc-edit".to_owned(),
                name: "edit".to_owned(),
                input: json!({ "path": "src/math.js" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "tc-edit".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("updated".to_owned()),
                exit_code: Some(0),
                metadata: Some(ToolCallMetadata {
                    files: vec![
                        ToolFileChange {
                            path: String::new(),
                            additions: Some(10),
                            deletions: None,
                            diff: None,
                            is_new: None,
                            edit_count: None,
                        },
                        ToolFileChange {
                            path: "src/math.js".to_owned(),
                            additions: Some(3),
                            deletions: Some(1),
                            diff: None,
                            is_new: Some(false),
                            edit_count: Some(1),
                        },
                    ],
                    ..ToolCallMetadata::default()
                }),
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    rig.git.set_changed_files(Vec::new());
    let response = rig
        .submit(
            "spawn-edit-worker",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("implementer"),
                    Some("alpha"),
                    "edit math",
                    None,
                )],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_workers(&response).workers.remove(0);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    let paths: Vec<&str> = finished
        .changed_files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(paths, vec!["src/math.js"]);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn multi_segment_narration_keeps_four_field_report_parseable() {
    let alpha = provider("alpha");
    let report = complete_report("done", "inspected layout", "none");
    alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "I will inspect the repository.".to_owned(),
                segment_id: Some("msg-1".to_owned()),
            },
            NormalizedAgentEvent::TextDelta {
                text: "Second narration message.".to_owned(),
                segment_id: Some("msg-2".to_owned()),
            },
            NormalizedAgentEvent::TextDelta {
                text: report.clone(),
                segment_id: Some("msg-3".to_owned()),
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-multi-segment",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    "report with narration",
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                )],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_workers(&response).workers.remove(0);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    let summary = finished.result_summary.as_deref().expect("result summary");
    assert!(
        summary.contains(
            "I will inspect the repository.\n\nSecond narration message.\n\n**Status**: done"
        ),
        "{summary}"
    );
    for field in [
        "**Status**: done",
        "**Summary**: inspected layout",
        "**Evidence**:",
        "**Open items**: none",
    ] {
        assert!(
            summary.contains(field),
            "missing field `{field}` in {summary}"
        );
    }
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Done));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn multi_target_delegation_record_lists_every_goal_and_siblings_have_no_parent() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(vec![alpha.clone()]).await;
    let created = rig
        .submit(
            "multi-target-thread",
            Command::ThreadCreate(ThreadCreateParams {
                project_id: rig.project_id.clone(),
                title: "New Thread".to_owned(),
                provider: "alpha".to_owned(),
                model: "m".to_owned(),
                reasoning_effort: None,
                permission_mode: PermissionMode::Supervised,
                interaction_mode: InteractionMode::Normal,
                workspace_mode: None,
                worktree_base_branch: None,
            }),
        )
        .await;
    assert_eq!(created.status, CommandStatus::Accepted);
    let thread_id = created.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let response = rig
        .submit(
            "multi-target-spawn",
            Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
                thread_id: thread_id.clone(),
                parent_turn_id: None,
                trigger_source: braid_protocol::agent_team::AgentTeamTriggerSource::UserMention,
                permission_mode: None,
                targets: vec![
                    target(
                        Some("scout"),
                        Some("alpha"),
                        "Survey repository layout",
                        None,
                    ),
                    target(
                        Some("implementer"),
                        Some("alpha"),
                        "Implement the feature",
                        None,
                    ),
                ],
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let workers = spawn_workers(&response).workers;
    assert_eq!(workers.len(), 2);
    for worker in &workers {
        assert_eq!(worker.parent_worker_id, None);
        assert_eq!(worker.depth, 0);
    }
    let turns = rig
        .storage
        .list_turns(&thread_id)
        .await
        .expect("thread turns");
    let delegation = turns
        .iter()
        .find(|turn| turn.user_message.text.contains("[Agent Team delegation]"))
        .expect("delegation record");
    for expected in [
        "@scout",
        "Survey repository layout",
        "@implementer",
        "Implement the feature",
    ] {
        assert!(
            delegation.user_message.text.contains(expected),
            "missing `{expected}` in {:?}",
            delegation.user_message.text
        );
    }
    let thread = rig
        .storage
        .get_thread(&thread_id)
        .await
        .expect("thread lookup")
        .expect("thread");
    assert_eq!(thread.title, "Survey repository layout");
    let worker_ids: Vec<String> = workers.iter().map(|w| w.worker_id.clone()).collect();
    rig.handle
        .wait_agent_team_workers(&thread_id, &worker_ids, Duration::from_secs(10))
        .await
        .expect("workers should finish");
    rig.handle.shutdown().await;
}

fn complete_report(verdict: &str, summary: &str, open_items: &str) -> String {
    format!(
        "**Status**: {verdict}\n**Summary**: {summary}\n**Evidence**: \
         `cargo test -p braid-core --test agent_team_worker_turns_tests` passed at \
         crates/braid-core/tests/agent_team_worker_turns_tests.rs:380\n\
         **Open items**: {open_items}\n\nVERDICT: {verdict}"
    )
}

fn text_script(text: &str) -> MockTurnScript {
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

#[tokio::test]
async fn spawn_preflight_rejects_placeholder_verify_commands() {
    let alpha = provider("alpha");
    let rig = Rig::new(vec![alpha]).await;
    let mut placeholder_target = target(
        None,
        Some("alpha"),
        "run placeholder verification",
        Some(AgentTeamPermissionPolicy::ReadOnly),
    );
    placeholder_target.task_packet.verify_commands = vec!["pnpm --filter <pkg> test".to_owned()];
    let response = rig
        .submit(
            "spawn-placeholder-verify",
            Command::AgentTeamWorkerSpawn(spawn_params(&rig.thread_id, vec![placeholder_target])),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Rejected);
    let error = response.error.expect("placeholder rejection error");
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(
        error.message.contains("<pkg>"),
        "rejection must name the placeholder command: {}",
        error.message
    );
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    assert!(
        workers.is_empty(),
        "no worker row may be created on rejection"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn spawn_preflight_rejects_read_only_worker_requiring_network() {
    let alpha = provider("alpha");
    let rig = Rig::new(vec![alpha]).await;
    let mut network_target = target(
        None,
        Some("alpha"),
        "needs network",
        Some(AgentTeamPermissionPolicy::ReadOnly),
    );
    network_target.task_packet.required_capabilities = Some(vec!["network".to_owned()]);
    let response = rig
        .submit(
            "spawn-read-only-network",
            Command::AgentTeamWorkerSpawn(spawn_params(&rig.thread_id, vec![network_target])),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Rejected);
    let error = response.error.expect("capability rejection error");
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(
        error
            .message
            .contains("read-only worker cannot perform required capability `network`"),
        "unexpected capability rejection: {}",
        error.message
    );

    let mut unknown_target = target(
        None,
        Some("alpha"),
        "unknown capability",
        Some(AgentTeamPermissionPolicy::ReadOnly),
    );
    unknown_target.task_packet.required_capabilities = Some(vec!["gpu".to_owned()]);
    let unknown = rig
        .submit(
            "spawn-unknown-capability",
            Command::AgentTeamWorkerSpawn(spawn_params(&rig.thread_id, vec![unknown_target])),
        )
        .await;
    assert_eq!(unknown.status, CommandStatus::Rejected);
    let error = unknown.error.expect("unknown capability rejection");
    assert_eq!(error.code, ErrorCode::ValidationFailed);
    assert!(
        error.message.contains("unknown required capability `gpu`"),
        "unexpected unknown capability message: {}",
        error.message
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn spawn_preflight_rejects_missing_parent_workspace() {
    let alpha = provider("alpha");
    let rig = Rig::new(vec![alpha]).await;
    let root = rig._dir.path().join("repo");
    assert!(root.is_dir(), "rig project root must exist before removal");
    std::fs::remove_dir_all(&root).expect("remove project root");
    let response = rig
        .submit(
            "spawn-missing-workspace",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    "missing workspace",
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                )],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Rejected);
    let error = response.error.expect("workspace rejection error");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(
        error.message.contains("missing or not a directory"),
        "unexpected workspace rejection: {}",
        error.message
    );
    let workers = rig
        .storage
        .list_agent_team_workers(&rig.thread_id)
        .await
        .expect("workers");
    assert!(
        workers.is_empty(),
        "no worker row may be created on rejection"
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn failed_verification_downgrades_self_reported_done_to_blocked() {
    let alpha = provider("alpha");
    let report = "**Status**: done\n**Summary**: implemented\n**Evidence**: ran checks\n\
                  **Open items**: none\n\nVERDICT: done";
    alpha.queue_turn(text_script(report));
    let rig = Rig::new(vec![alpha]).await;
    let mut worker_target = target(
        None,
        Some("alpha"),
        "verify failure",
        Some(AgentTeamPermissionPolicy::ReadOnly),
    );
    worker_target.task_packet.verify_commands = vec!["exit 3".to_owned()];
    let response = rig
        .submit(
            "spawn-failed-verify",
            Command::AgentTeamWorkerSpawn(spawn_params(&rig.thread_id, vec![worker_target])),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_workers(&response).workers.remove(0);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Blocked));
    assert_eq!(finished.verification_results.len(), 1);
    assert!(!finished.verification_results[0].passed);
    assert_eq!(finished.verification_results[0].exit_code, Some(3));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn long_result_summary_over_4000_chars_is_stored_intact() {
    let alpha = provider("alpha");
    let body = format!(
        "**Status**: done\n**Summary**: {}\n**Evidence**: `cargo test -p braid-core --test agent_team_worker_turns_tests` passed at crates/braid-core/tests/agent_team_worker_turns_tests.rs:1660\n**Open items**: none\n\nVERDICT: done",
        "x".repeat(5200)
    );
    alpha.queue_turn(text_script(&body));
    let rig = Rig::new(vec![alpha]).await;
    let response = rig
        .submit(
            "spawn-long-summary",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    None,
                    Some("alpha"),
                    "long report",
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                )],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_workers(&response).workers.remove(0);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    let stored = finished.result_summary.as_deref().expect("result summary");
    assert!(stored.len() > 5000, "summary must not be truncated");
    assert_eq!(stored, body.trim());
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Done));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn progress_percent_persists_and_clears_when_a_followup_starts_a_new_turn() {
    let alpha = provider("alpha");
    alpha.queue_turn(MockTurnScript {
        gate_start: true,
        ..Default::default()
    });
    let rig = Rig::new(vec![alpha.clone()]).await;
    let response = rig
        .submit(
            "spawn-progress",
            Command::AgentTeamWorkerSpawn(spawn_params(
                &rig.thread_id,
                vec![target(
                    Some("scout"),
                    Some("alpha"),
                    "track progress",
                    Some(AgentTeamPermissionPolicy::ReadOnly),
                )],
            )),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_workers(&response).workers.remove(0);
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
                    .is_some_and(|worker| {
                        matches!(
                            worker.status,
                            AgentTeamWorkerStatus::Preparing | AgentTeamWorkerStatus::Running
                        )
                    })
            }
        })
        .await,
        "worker should be active"
    );

    let (reported, event) = rig
        .handle
        .report_agent_team_worker_progress(&worker.worker_id, "halfway", Some(40))
        .await
        .expect("progress report should succeed");
    assert_eq!(reported.latest_progress.as_deref(), Some("halfway"));
    assert_eq!(reported.latest_progress_percent, Some(40));
    assert!(reported.progress_updated_at.is_some());
    assert_eq!(event.kind, AgentTeamWorkerEventKind::Progress);
    assert_eq!(event.percent, Some(40));
    let stored = rig
        .storage
        .get_agent_team_worker(&worker.worker_id)
        .await
        .expect("worker lookup")
        .expect("worker row");
    assert_eq!(stored.latest_progress.as_deref(), Some("halfway"));
    assert_eq!(stored.latest_progress_percent, Some(40));
    assert_eq!(stored.progress_updated_at, reported.progress_updated_at);

    // A progress line without a percent keeps the previously reported percent.
    let (without_percent, _) = rig
        .handle
        .report_agent_team_worker_progress(&worker.worker_id, "still halfway", None)
        .await
        .expect("progress report without percent should succeed");
    assert_eq!(
        without_percent.latest_progress.as_deref(),
        Some("still halfway")
    );
    assert_eq!(without_percent.latest_progress_percent, Some(40));

    // Release the first turn so the worker reaches a terminal state.
    alpha.release_start();
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);

    // A follow-up starts a new turn and must clear all stale progress fields.
    alpha.queue_turn(MockTurnScript {
        hold_until_cancel: true,
        ..Default::default()
    });
    let followup = rig
        .submit(
            "followup-progress",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: worker.worker_id.clone(),
                text: "second".to_owned(),
            }),
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Accepted, "{followup:?}");
    let followup_worker: braid_protocol::agent_team::AgentTeamWorkerSummary =
        serde_json::from_value(followup.data.clone()).expect("followup worker summary");
    assert_eq!(followup_worker.latest_progress, None);
    assert_eq!(followup_worker.latest_progress_percent, None);
    assert_eq!(followup_worker.progress_updated_at, None);
    let followup_running = wait_until(|| {
        let storage = rig.storage.clone();
        let worker_id = worker.worker_id.clone();
        async move {
            storage
                .get_agent_team_worker(&worker_id)
                .await
                .ok()
                .flatten()
                .is_some_and(|worker| worker.status == AgentTeamWorkerStatus::Running)
        }
    })
    .await;
    if !followup_running {
        let diag = rig
            .storage
            .get_agent_team_worker(&worker.worker_id)
            .await
            .expect("diag lookup")
            .expect("diag worker");
        panic!("follow-up turn should be running: {diag:?}");
    }
    let stored_new_turn = rig
        .storage
        .get_agent_team_worker(&worker.worker_id)
        .await
        .expect("worker lookup")
        .expect("worker row");
    assert_eq!(stored_new_turn.latest_progress, None);
    assert_eq!(stored_new_turn.latest_progress_percent, None);
    assert_eq!(stored_new_turn.progress_updated_at, None);

    let (reported_again, event_again) = rig
        .handle
        .report_agent_team_worker_progress(&worker.worker_id, "second turn", Some(85))
        .await
        .expect("second progress report should succeed");
    assert_eq!(
        reported_again.latest_progress.as_deref(),
        Some("second turn")
    );
    assert_eq!(reported_again.latest_progress_percent, Some(85));
    assert_eq!(event_again.kind, AgentTeamWorkerEventKind::Progress);
    assert_eq!(event_again.percent, Some(85));
    let stored_again = rig
        .storage
        .get_agent_team_worker(&worker.worker_id)
        .await
        .expect("worker lookup")
        .expect("worker row");
    assert_eq!(stored_again.latest_progress.as_deref(), Some("second turn"));
    assert_eq!(stored_again.latest_progress_percent, Some(85));
    assert!(stored_again.progress_updated_at.is_some());

    let cancelled = rig
        .submit(
            "cancel-progress-again",
            Command::AgentTeamWorkerCancel(AgentTeamWorkerCancelParams {
                thread_id: rig.thread_id.clone(),
                worker_id: worker.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(cancelled.status, CommandStatus::Accepted);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn accepted_exit_code_passes_verification_and_keeps_done() {
    let alpha = provider("alpha");
    let report = complete_report("done", "ok", "none");
    alpha.queue_turn(text_script(&report));
    let rig = Rig::new(vec![alpha]).await;
    let mut worker_target = target(
        None,
        Some("alpha"),
        "accepted exit code",
        Some(AgentTeamPermissionPolicy::ReadOnly),
    );
    worker_target.task_packet.verify_commands = vec!["exit 100".to_owned()];
    worker_target.task_packet.verify_exit_codes = Some(std::collections::BTreeMap::from([(
        "exit 100".to_owned(),
        vec![100],
    )]));
    let response = rig
        .submit(
            "spawn-accepted-exit",
            Command::AgentTeamWorkerSpawn(spawn_params(&rig.thread_id, vec![worker_target])),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let worker = spawn_workers(&response).workers.remove(0);
    let finished = wait_worker(&rig, &worker.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(finished.verification_results.len(), 1);
    assert!(finished.verification_results[0].passed);
    assert_eq!(finished.verification_results[0].exit_code, Some(100));
    assert_eq!(finished.reported_verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(finished.verdict, Some(AgentTeamVerdict::Done));
    rig.handle.shutdown().await;
}
