//! End-to-end Protocol v5 Agent Team workflow integration coverage.
//!
//! One chain drives the full collaboration loop through the real runtime and storage:
//! Main Session -> @scout -> pinned ThreadArtifact -> supervised @implementer on an isolated
//! worktree with changed files and a verification gate -> heterogeneous read-only @reviewer on the
//! unmerged worktree returning changes_requested -> original @implementer follow-up keeping
//! cumulative usage -> reviewer re-check approved -> worktree merge -> full-chain UsageSummary ->
//! plugin-disabled graceful degradation.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::ports::{
    AGENT_TEAM_PLUGIN_KEY, AgentTeamWorktreeMergeRequest, CheckpointDeletion, CheckpointRequest,
    CheckpointRestoreOutcome, CheckpointRestoreRequest, CheckpointSnapshot, GitWorkspacePort,
    NormalizedAgentEvent, PluginRuntimeGate, PortError, ProviderRegistry, WorktreeFinishOutcome,
    WorktreeFinishRequest, WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeReopenOutcome,
    WorktreeReopenRequest, WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamParentContextMode, AgentTeamPermissionPolicy,
    AgentTeamVerdict, AgentTeamWorkerItemKind, AgentTeamWorkerStatus, AgentTeamWorktreeMergeState,
    ThreadArtifactKind, ThreadArtifactSource,
};
use braid_protocol::domain::{
    DeliveryIntent, DispatchMode, InteractionMode, PermissionMode, ToolCallMetadata,
    ToolCallStatus, ToolFileChange, TurnUsage, UserMessage, WorkspaceKind, WorkspaceStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::http::UsageSource;
use braid_protocol::rpc::{
    AgentTeamAgentListParams, AgentTeamPolicyUpdateParams, AgentTeamWorkerFollowupParams,
    AgentTeamWorkerHistoryParams, AgentTeamWorkerHistoryResult, AgentTeamWorkerSpawnParams,
    AgentTeamWorkerSpawnResult, AgentTeamWorkerSpawnTarget, AgentTeamWorkerTurnsParams,
    AgentTeamWorkerTurnsResult, AgentTeamWorktreeMergeParams, AgentTeamWorktreeMergeResult,
    Command, CommandEnvelope, CommandStatus, MessageSubmitParams, ThreadArtifactListParams,
    ThreadArtifactListResult, ThreadArtifactSetPinnedParams, ThreadArtifactUpsertParams,
    ThreadArtifactUpsertResult, ThreadCreateParams,
};
use tempfile::TempDir;

use serde_json::json;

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

struct FakeGit {
    root: PathBuf,
    review_mount: PathBuf,
    diff_stat: Mutex<String>,
    changed_files: Mutex<Vec<ToolFileChange>>,
    merges: Mutex<Vec<AgentTeamWorktreeMergeRequest>>,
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
        }
    }

    fn set_diff_stat(&self, stat: &str) {
        *self.diff_stat.lock().unwrap() = stat.to_owned();
    }

    fn set_changed_files(&self, files: Vec<ToolFileChange>) {
        *self.changed_files.lock().unwrap() = files;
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
    main_workspace_id: String,
    alpha: Arc<MockProvider>,
    beta: Arc<MockProvider>,
    gamma: Arc<MockProvider>,
    git: Arc<FakeGit>,
    active: Arc<AtomicBool>,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let alpha = Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()));
        let beta = Arc::new(MockProvider::new("beta", ProviderCapabilities::default()));
        let gamma = Arc::new(MockProvider::new("gamma", ProviderCapabilities::default()));
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![
            alpha.clone(),
            beta.clone(),
            gamma.clone(),
        ]));
        let git = Arc::new(FakeGit::new(dir.path().join("worktrees")));
        let active = Arc::new(AtomicBool::new(true));
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs,
            RuntimeConfig {
                plugin_gate: Arc::new(ToggleGate(active.clone())),
                ..Default::default()
            },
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
                "Agent Team V5 Integration",
                project_root.to_str().expect("root path"),
                "main",
            )
            .await
            .expect("project")
            .project_id;
        let response = handle
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id,
                    title: "V5 Main Session".to_owned(),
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
        assert_eq!(response.status, CommandStatus::Accepted);
        let thread_id = response.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let thread = storage
            .get_thread(&thread_id)
            .await
            .expect("thread lookup")
            .expect("thread");
        let policy = handle
            .submit(envelope(
                "policy-default",
                Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                    max_concurrency: Some(4),
                    auto_merge_if_clean: None,
                    review_rounds_limit: Some(4),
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
            main_workspace_id: thread.workspace_id,
            alpha,
            beta,
            gamma,
            git,
            active,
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

    async fn wait_worker(
        &self,
        worker_id: &str,
    ) -> braid_protocol::agent_team::AgentTeamWorkerSummary {
        self.handle
            .wait_agent_team_workers(
                &self.thread_id,
                std::slice::from_ref(&worker_id.to_owned()),
                Duration::from_secs(10),
            )
            .await
            .expect("worker terminal")
            .remove(0)
    }
}

fn spawn_target(
    agent_id: &str,
    provider: Option<&str>,
    title: &str,
    goal: &str,
) -> AgentTeamWorkerSpawnTarget {
    AgentTeamWorkerSpawnTarget {
        agent_id: Some(agent_id.to_owned()),
        provider: provider.map(str::to_owned),
        model: Some("m".to_owned()),
        reasoning_effort: None,
        permission_policy: None,
        isolation_mode: None,
        title: Some(title.to_owned()),
        auto_feedback: None,
        task_packet: braid_protocol::agent_team::AgentTeamTaskPacket {
            goal: goal.to_owned(),
            ..Default::default()
        },
    }
}

fn spawn_command(
    thread_id: &str,
    parent_turn_id: Option<&str>,
    target: AgentTeamWorkerSpawnTarget,
) -> Command {
    Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
        thread_id: thread_id.to_owned(),
        parent_turn_id: parent_turn_id.map(str::to_owned),
        trigger_source: braid_protocol::agent_team::AgentTeamTriggerSource::UserMention,
        permission_mode: None,
        targets: vec![target],
    })
}

fn spawn_worker(
    response: &braid_protocol::rpc::CommandResponse,
) -> braid_protocol::agent_team::AgentTeamWorkerSummary {
    let mut result: AgentTeamWorkerSpawnResult =
        serde_json::from_value(response.data.clone()).expect("spawn result");
    result.workers.remove(0)
}

fn usage(input: u64, output: u64, cost: f64) -> TurnUsage {
    TurnUsage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: input + output,
        cost_usd: Some(cost),
        generation_ms: Some(100),
    }
}

fn text_turn(text: &str, usage: Option<TurnUsage>) -> MockTurnScript {
    MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: text.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage },
        ],
        ..Default::default()
    }
}

#[tokio::test]
async fn v5_full_chain_scout_artifact_implement_review_followup_merge_usage_and_plugin_off() {
    let rig = Rig::new().await;

    // Main Session turn supplies both consensus context and main_session usage.
    rig.alpha.queue_turn(text_turn(
        "Main session plan accepted",
        Some(usage(30, 20, 0.5)),
    ));
    let main_submit = rig
        .submit(
            "main-turn",
            Command::MessageSubmit(MessageSubmitParams {
                thread_id: rig.thread_id.clone(),
                message: UserMessage {
                    text: "Build the feature through the agent team".to_owned(),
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
                            turn.assistant_message.as_deref() == Some("Main session plan accepted")
                        })
                    })
                    .unwrap_or(false)
            }
        })
        .await
    );
    let main_turn = rig
        .storage
        .list_turns(&rig.thread_id)
        .await
        .expect("main turns")
        .into_iter()
        .find(|turn| turn.assistant_message.as_deref() == Some("Main session plan accepted"))
        .expect("completed main turn");

    // 1. Main Session mentions @scout (provider beta) and receives a completed worker.
    rig.beta.queue_turn(text_turn(
        "Scout mapped the repository\nVERDICT: done",
        Some(usage(12, 8, 0.2)),
    ));
    let scout_response = rig
        .submit(
            "spawn-scout",
            spawn_command(
                &rig.thread_id,
                Some(&main_turn.turn_id),
                spawn_target(
                    "scout",
                    Some("beta"),
                    "Scout repository",
                    "Survey repository layout",
                ),
            ),
        )
        .await;
    assert_eq!(scout_response.status, CommandStatus::Accepted);
    let scout = spawn_worker(&scout_response);
    assert_eq!(scout.provider, "beta");
    assert_eq!(scout.permission_policy, AgentTeamPermissionPolicy::ReadOnly);
    assert_eq!(scout.isolation_mode, AgentTeamIsolationMode::SharedRead);
    let scout_finished = rig.wait_worker(&scout.worker_id).await;
    assert_eq!(scout_finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(scout_finished.verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(
        scout_finished
            .total_usage
            .as_ref()
            .map(|usage| usage.total_tokens),
        Some(20)
    );

    // 2. Pin a generic ThreadArtifact as default handoff context.
    let artifact_response = rig
        .submit(
            "pin-spec-artifact",
            Command::ThreadArtifactUpsert(ThreadArtifactUpsertParams {
                thread_id: rig.thread_id.clone(),
                artifact_id: None,
                path: "docs/spec.md".to_owned(),
                title: "Feature Spec".to_owned(),
                kind: ThreadArtifactKind::Spec,
                source: ThreadArtifactSource::Workspace,
                source_worker_id: None,
                pinned: true,
            }),
        )
        .await;
    assert_eq!(artifact_response.status, CommandStatus::Accepted);
    let artifact: ThreadArtifactUpsertResult =
        serde_json::from_value(artifact_response.data).expect("artifact upsert");
    assert!(artifact.artifact.pinned);
    assert_eq!(artifact.artifact.kind, ThreadArtifactKind::Spec);
    let artifact_id = artifact.artifact.artifact_id;

    // 3. Supervised @implementer runs in an isolated worktree with pinned artifact context,
    // real changed files and a deterministic verification gate.
    rig.alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "Implemented the feature\nVERDICT: done".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::ToolStarted {
                tool_call_id: "tc-write".to_owned(),
                name: "edit".to_owned(),
                input: json!({ "path": "src/feature.rs" }),
            },
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id: "tc-write".to_owned(),
                status: ToolCallStatus::Completed,
                output_preview: Some("wrote feature and report".to_owned()),
                exit_code: Some(0),
                metadata: Some(ToolCallMetadata {
                    files: vec![
                        ToolFileChange {
                            path: "src/feature.rs".to_owned(),
                            additions: Some(24),
                            deletions: Some(2),
                            diff: None,
                            is_new: Some(true),
                            edit_count: Some(1),
                        },
                        ToolFileChange {
                            path: "docs/impl-report.md".to_owned(),
                            additions: Some(6),
                            deletions: Some(0),
                            diff: None,
                            is_new: Some(true),
                            edit_count: Some(1),
                        },
                    ],
                    ..ToolCallMetadata::default()
                }),
            },
            NormalizedAgentEvent::TurnCompleted {
                usage: Some(usage(60, 40, 1.0)),
            },
        ],
        ..Default::default()
    });
    rig.git.set_diff_stat(
        " src/feature.rs  | 26 ++++++++++++++++--\n docs/impl-report.md | 6 ++++++\n 2 files changed",
    );
    rig.git.set_changed_files(vec![ToolFileChange {
        path: "src/git-diff.rs".to_owned(),
        additions: Some(3),
        deletions: Some(1),
        diff: None,
        is_new: Some(false),
        edit_count: None,
    }]);

    let mut implementer_target = spawn_target(
        "implementer",
        Some("alpha"),
        "Implement feature",
        "Implement the pinned feature spec",
    );
    implementer_target.task_packet.read_scope = vec!["src".to_owned(), "docs".to_owned()];
    implementer_target.task_packet.write_scope = vec![
        "src/feature.rs".to_owned(),
        "docs/impl-report.md".to_owned(),
    ];
    implementer_target.task_packet.verify_commands =
        vec!["python3 -c \"import sys; print('verification gate ok'); sys.exit(0)\"".to_owned()];
    implementer_target.task_packet.expected_verdict = Some("done".to_owned());
    implementer_target
        .task_packet
        .upstream_worker_ids
        .push(scout.worker_id.clone());
    let implementer_response = rig
        .submit(
            "spawn-implementer",
            spawn_command(&rig.thread_id, Some(&main_turn.turn_id), implementer_target),
        )
        .await;
    assert_eq!(implementer_response.status, CommandStatus::Accepted);
    let implementer = spawn_worker(&implementer_response);
    assert_eq!(implementer.agent_id.as_deref(), Some("implementer"));
    assert_eq!(
        implementer.permission_policy,
        AgentTeamPermissionPolicy::IsolatedWrite
    );
    assert_eq!(
        implementer.isolation_mode,
        AgentTeamIsolationMode::IsolatedWorktree
    );
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );
    assert_eq!(
        implementer.task_packet.parent_context_mode,
        AgentTeamParentContextMode::SummaryAndPinnedArtifacts
    );
    assert!(implementer.task_packet.artifact_refs.contains(&artifact_id));
    let digest = implementer
        .task_packet
        .handoff_digest
        .as_deref()
        .expect("handoff digest");
    assert!(digest.contains("docs/spec.md"), "{digest}");
    assert!(digest.contains("Feature Spec"), "{digest}");
    assert!(digest.contains(&scout.worker_id), "{digest}");

    let implementer_done = rig.wait_worker(&implementer.worker_id).await;
    assert_eq!(implementer_done.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(implementer_done.verdict, Some(AgentTeamVerdict::Done));
    assert!(
        implementer_done
            .changed_files
            .iter()
            .any(|file| file.path == "src/feature.rs")
    );
    assert!(
        implementer_done
            .changed_files
            .iter()
            .any(|file| file.path == "docs/impl-report.md")
    );
    assert!(
        implementer_done
            .changed_files
            .iter()
            .any(|file| file.path == "src/git-diff.rs")
    );
    assert_eq!(implementer_done.verification_results.len(), 1);
    let verification = &implementer_done.verification_results[0];
    assert!(verification.passed);
    assert_eq!(verification.exit_code, Some(0));
    assert!(!verification.timed_out);
    assert!(verification.output_preview.contains("verification gate ok"));
    assert_eq!(
        implementer_done
            .total_usage
            .as_ref()
            .map(|usage| usage.total_tokens),
        Some(100)
    );
    assert!(implementer_done.worktree_branch.is_some());
    let implementer_workspace = rig
        .storage
        .get_workspace(&implementer.workspace_id)
        .await
        .expect("workspace lookup")
        .expect("implementer worktree workspace");
    assert_eq!(implementer_workspace.kind, WorkspaceKind::Worktree);
    assert_eq!(implementer_workspace.status, WorkspaceStatus::Active);
    assert_ne!(implementer.workspace_id, rig.main_workspace_id);

    // The implementer-created report document is auto-collected as a generic artifact, and the
    // pinned spec remains listed.
    let artifacts_after_implement = rig
        .submit(
            "list-artifacts-after-implement",
            Command::ThreadArtifactList(ThreadArtifactListParams {
                thread_id: rig.thread_id.clone(),
            }),
        )
        .await;
    assert_eq!(artifacts_after_implement.status, CommandStatus::Accepted);
    let artifacts: ThreadArtifactListResult =
        serde_json::from_value(artifacts_after_implement.data).expect("artifacts");
    let report_artifact = artifacts
        .artifacts
        .iter()
        .find(|artifact| artifact.path == "docs/impl-report.md")
        .expect("worker report artifact auto-collected");
    assert_eq!(report_artifact.kind, ThreadArtifactKind::Report);
    assert_eq!(report_artifact.source, ThreadArtifactSource::AgentWorker);
    assert_eq!(
        report_artifact.source_worker_id.as_deref(),
        Some(implementer.worker_id.as_str())
    );
    assert!(
        artifacts
            .artifacts
            .iter()
            .any(|artifact| artifact.artifact_id == artifact_id && artifact.pinned)
    );

    // 4. @reviewer chooses a heterogeneous provider, mounts the unmerged implementer worktree
    // read-only and requests changes.
    rig.gamma.queue_turn(text_turn(
        "Found a missing edge case\nVERDICT: changes_requested",
        Some(usage(20, 10, 0.3)),
    ));
    let mut reviewer_target = spawn_target(
        "reviewer",
        None,
        "Review feature",
        "Review the implementation",
    );
    reviewer_target
        .task_packet
        .upstream_worker_ids
        .push(scout.worker_id.clone());
    reviewer_target
        .task_packet
        .upstream_worker_ids
        .push(implementer.worker_id.clone());
    reviewer_target.task_packet.expected_verdict = Some("approved".to_owned());
    let reviewer_response = rig
        .submit(
            "spawn-reviewer",
            spawn_command(&rig.thread_id, Some(&main_turn.turn_id), reviewer_target),
        )
        .await;
    assert_eq!(reviewer_response.status, CommandStatus::Accepted);
    let reviewer = spawn_worker(&reviewer_response);
    assert_eq!(reviewer.agent_id.as_deref(), Some("reviewer"));
    assert_eq!(reviewer.provider, "gamma");
    let routing_note = reviewer.routing_note.clone().expect("routing note");
    assert!(routing_note.contains("alpha"), "{routing_note}");
    assert!(routing_note.contains("beta"), "{routing_note}");
    assert!(routing_note.contains("gamma"), "{routing_note}");
    assert_eq!(
        reviewer.permission_policy,
        AgentTeamPermissionPolicy::ReadOnly
    );
    assert_eq!(reviewer.isolation_mode, AgentTeamIsolationMode::SharedRead);
    assert_eq!(
        reviewer.task_packet.workspace_from_worker_id.as_deref(),
        Some(implementer.worker_id.as_str())
    );

    let reviewer_changes = rig.wait_worker(&reviewer.worker_id).await;
    assert_eq!(reviewer_changes.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(
        reviewer_changes.verdict,
        Some(AgentTeamVerdict::ChangesRequested)
    );
    let review_context = rig
        .gamma
        .contexts()
        .into_iter()
        .rev()
        .find(|context| context.turn_id == reviewer.worker_id)
        .expect("reviewer context");
    assert_eq!(
        review_context.cwd.canonicalize().expect("review cwd"),
        rig.git.review_mount.canonicalize().expect("review mount")
    );
    let review_instructions = review_context
        .session_instructions
        .as_deref()
        .expect("reviewer instructions");
    assert!(
        review_instructions.contains("Read-only worktree mount"),
        "{review_instructions}"
    );
    assert!(
        review_instructions.contains("src/feature.rs"),
        "{review_instructions}"
    );
    let unmerged = rig
        .storage
        .get_agent_team_worker(&implementer.worker_id)
        .await
        .expect("worker lookup")
        .expect("implementer worker");
    assert_eq!(
        unmerged.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );
    let still_active = rig
        .storage
        .get_workspace(&implementer.workspace_id)
        .await
        .expect("workspace lookup")
        .expect("worktree workspace");
    assert_eq!(still_active.status, WorkspaceStatus::Active);

    // 5. Follow up the SAME implementer worker: same session/worktree, cumulative usage grows
    // instead of being overwritten by the latest turn usage.
    rig.alpha.queue_turn(MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: "Fixed the edge case\nVERDICT: done".to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted {
                usage: Some(usage(25, 15, 0.4)),
            },
        ],
        ..Default::default()
    });
    let followup = rig
        .submit(
            "followup-implementer",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: implementer.worker_id.clone(),
                text: "Address the reviewer's missing edge case.".to_owned(),
            }),
        )
        .await;
    assert_eq!(followup.status, CommandStatus::Accepted);
    let implementer_followed = rig.wait_worker(&implementer.worker_id).await;
    assert_eq!(
        implementer_followed.status,
        AgentTeamWorkerStatus::Completed
    );
    assert_eq!(implementer_followed.verdict, Some(AgentTeamVerdict::Done));
    assert_eq!(implementer_followed.worker_id, implementer.worker_id);
    assert_eq!(implementer_followed.workspace_id, implementer.workspace_id);
    assert_eq!(
        implementer_followed.worktree_branch,
        implementer_done.worktree_branch
    );
    assert_eq!(implementer_followed.turn_count, 2);
    let latest = implementer_followed.usage.as_ref().expect("latest usage");
    assert_eq!(latest.total_tokens, 40);
    let cumulative = implementer_followed
        .total_usage
        .as_ref()
        .expect("cumulative usage");
    assert_eq!(cumulative.input_tokens, 85);
    assert_eq!(cumulative.output_tokens, 55);
    assert_eq!(cumulative.total_tokens, 140);
    assert!((cumulative.cost_usd.expect("cost") - 1.4).abs() < 1e-9);
    assert_eq!(
        implementer_followed.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );
    let alpha_contexts = rig.alpha.contexts();
    let implementer_followups: Vec<_> = alpha_contexts
        .iter()
        .filter(|context| context.turn_id == implementer.worker_id)
        .collect();
    assert_eq!(implementer_followups.len(), 2);
    assert_eq!(
        implementer_followups[1].user_message.text,
        "Address the reviewer's missing edge case."
    );
    assert!(implementer_done.provider_session_id.is_some());
    assert_eq!(
        implementer_followups[1].provider_session_id,
        implementer_done.provider_session_id
    );

    // 6. Reviewer re-check approves the follow-up on the same read-only mount.
    rig.gamma.queue_turn(text_turn(
        "Edge case covered\nVERDICT: approved",
        Some(usage(12, 8, 0.2)),
    ));
    let recheck = rig
        .submit(
            "followup-reviewer",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: reviewer.worker_id.clone(),
                text: "Re-review after the implementer follow-up.".to_owned(),
            }),
        )
        .await;
    assert_eq!(recheck.status, CommandStatus::Accepted);
    let reviewer_approved = rig.wait_worker(&reviewer.worker_id).await;
    assert_eq!(reviewer_approved.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(reviewer_approved.verdict, Some(AgentTeamVerdict::Approved));
    assert_eq!(reviewer_approved.turn_count, 2);
    assert_eq!(
        reviewer_approved.routing_note.as_deref(),
        Some(routing_note.as_str())
    );
    let reviewer_total = reviewer_approved
        .total_usage
        .as_ref()
        .expect("reviewer cumulative usage");
    assert_eq!(reviewer_total.input_tokens, 32);
    assert_eq!(reviewer_total.output_tokens, 18);
    assert_eq!(reviewer_total.total_tokens, 50);
    assert!((reviewer_total.cost_usd.expect("cost") - 0.5).abs() < 1e-9);

    // 7. Merge the approved isolated worktree into the main workspace via a checkpoint.
    let merge_response = rig
        .submit(
            "merge-implementer-worktree",
            Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                thread_id: rig.thread_id.clone(),
                worker_id: implementer.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(merge_response.status, CommandStatus::Accepted);
    let merged: AgentTeamWorktreeMergeResult =
        serde_json::from_value(merge_response.data).expect("merge result");
    assert!(merged.merged);
    assert!(merged.conflict.is_none());
    assert!(merged.checkpoint_id.is_some());
    assert_eq!(
        merged.worker.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    assert_eq!(
        merged
            .worker
            .total_usage
            .as_ref()
            .map(|usage| usage.total_tokens),
        Some(140)
    );
    let merges = rig.git.merges();
    assert_eq!(merges.len(), 1);
    assert_eq!(
        merges[0].worktree_path,
        PathBuf::from(&implementer_workspace.worktree_path)
    );
    let main_workspace = rig
        .storage
        .get_workspace(&rig.main_workspace_id)
        .await
        .expect("main workspace lookup")
        .expect("main workspace");
    assert_eq!(
        merges[0].target_worktree_path,
        PathBuf::from(&main_workspace.worktree_path)
    );
    assert_eq!(merges[0].merge_target_branch, main_workspace.branch_name);
    let cleaned = rig
        .storage
        .get_workspace(&implementer.workspace_id)
        .await
        .expect("child workspace lookup")
        .expect("child workspace");
    assert_eq!(cleaned.status, WorkspaceStatus::Cleaned);
    assert!(!Path::new(&implementer_workspace.worktree_path).exists());

    // 8. Full-chain UsageSummary splits sources and groups cumulative worker usage by agent.
    let summary = rig.storage.usage_summary(30).await.expect("usage summary");
    assert_eq!(summary.totals.input_tokens, 159);
    assert_eq!(summary.totals.output_tokens, 101);
    assert_eq!(summary.totals.total_tokens, 260);
    // Delegation record turns carry no provider usage, so the total stays partial-cost while
    // reported cost keeps the known main-session and worker amounts.
    assert!(summary.totals.cost_usd.is_none());
    assert!((summary.cost.reported_usd - 2.6).abs() < 1e-9);
    assert_eq!(summary.cost.reported_turns, 4);
    assert_eq!(summary.cost.missing_turns, 3);
    let main_source = summary
        .sources
        .iter()
        .find(|source| source.source == UsageSource::MainSession)
        .expect("main_session source");
    assert_eq!(main_source.usage.total_tokens, 50);
    assert!(main_source.usage.cost_usd.is_none());
    assert!((main_source.cost.reported_usd - 0.5).abs() < 1e-9);
    assert_eq!(main_source.cost.reported_turns, 1);
    assert_eq!(main_source.cost.missing_turns, 3);
    let agent_source = summary
        .sources
        .iter()
        .find(|source| source.source == UsageSource::AgentTeam)
        .expect("agent_team source");
    assert_eq!(agent_source.usage.input_tokens, 129);
    assert_eq!(agent_source.usage.output_tokens, 81);
    assert_eq!(agent_source.usage.total_tokens, 210);
    assert!((agent_source.usage.cost_usd.expect("agent cost") - 2.1).abs() < 1e-9);
    assert_eq!(agent_source.cost.reported_turns, 3);
    assert_eq!(agent_source.cost.missing_turns, 0);
    for (agent_id, tokens, reported_cost, missing_turns) in [
        ("main_session", 50_u64, 0.5_f64, 3_u64),
        ("scout", 20, 0.2, 0),
        ("implementer", 140, 1.4, 0),
        ("reviewer", 50, 0.5, 0),
    ] {
        let group = summary
            .by_agent
            .iter()
            .find(|group| group.key == agent_id)
            .unwrap_or_else(|| panic!("missing by_agent group `{agent_id}`"));
        assert_eq!(group.usage.total_tokens, tokens, "{agent_id}");
        assert!(
            (group.cost.reported_usd - reported_cost).abs() < 1e-9,
            "{agent_id}"
        );
        assert_eq!(group.cost.missing_turns, missing_turns, "{agent_id}");
        if missing_turns == 0 {
            assert!(group.usage.cost_usd.is_some(), "{agent_id}");
        } else {
            assert!(group.usage.cost_usd.is_none(), "{agent_id}");
        }
    }

    // 9. Plugin disabled degrades gracefully: dispatch is rejected while generic ThreadArtifacts
    // still work and historical Agent Workers remain read-only queryable.
    rig.active.store(false, Ordering::SeqCst);

    let blocked_spawn = rig
        .submit(
            "spawn-while-disabled",
            spawn_command(
                &rig.thread_id,
                Some(&main_turn.turn_id),
                spawn_target("scout", Some("beta"), "Blocked scout", "must not dispatch"),
            ),
        )
        .await;
    assert_eq!(blocked_spawn.status, CommandStatus::Rejected);
    let blocked_error = blocked_spawn.error.expect("plugin_disabled error");
    assert_eq!(blocked_error.code, ErrorCode::InvalidRequest);
    assert!(
        blocked_error.message.contains("plugin_disabled"),
        "{blocked_error:?}"
    );
    let blocked_agents = rig
        .submit(
            "agents-while-disabled",
            Command::AgentTeamAgentList(AgentTeamAgentListParams::default()),
        )
        .await;
    assert_eq!(blocked_agents.status, CommandStatus::Rejected);

    // Generic ThreadArtifact pin/list stays available without the plugin.
    let archived_artifact = rig
        .submit(
            "upsert-artifact-while-disabled",
            Command::ThreadArtifactUpsert(ThreadArtifactUpsertParams {
                thread_id: rig.thread_id.clone(),
                artifact_id: None,
                path: "docs/retrospective.md".to_owned(),
                title: "Retrospective".to_owned(),
                kind: ThreadArtifactKind::Doc,
                source: ThreadArtifactSource::MainSession,
                source_worker_id: None,
                pinned: true,
            }),
        )
        .await;
    assert_eq!(archived_artifact.status, CommandStatus::Accepted);
    let repinned = rig
        .submit(
            "set-pinned-while-disabled",
            Command::ThreadArtifactSetPinned(ThreadArtifactSetPinnedParams {
                thread_id: rig.thread_id.clone(),
                artifact_id: artifact_id.clone(),
                pinned: true,
            }),
        )
        .await;
    assert_eq!(repinned.status, CommandStatus::Accepted);
    let disabled_artifacts = rig
        .submit(
            "list-artifacts-while-disabled",
            Command::ThreadArtifactList(ThreadArtifactListParams {
                thread_id: rig.thread_id.clone(),
            }),
        )
        .await;
    assert_eq!(disabled_artifacts.status, CommandStatus::Accepted);
    let disabled_list: ThreadArtifactListResult =
        serde_json::from_value(disabled_artifacts.data).expect("disabled artifacts");
    let pinned_paths: Vec<&str> = disabled_list
        .artifacts
        .iter()
        .filter(|artifact| artifact.pinned)
        .map(|artifact| artifact.path.as_str())
        .collect();
    assert!(pinned_paths.contains(&"docs/spec.md"), "{pinned_paths:?}");
    assert!(
        pinned_paths.contains(&"docs/retrospective.md"),
        "{pinned_paths:?}"
    );

    // Historical worker detail stays read-only readable through both history and structured turns.
    let history = rig
        .submit(
            "history-while-disabled",
            Command::AgentTeamWorkerHistory(AgentTeamWorkerHistoryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: implementer.worker_id.clone(),
                after_sequence: 0,
                limit: None,
            }),
        )
        .await;
    assert_eq!(history.status, CommandStatus::Accepted);
    let history: AgentTeamWorkerHistoryResult =
        serde_json::from_value(history.data).expect("worker history");
    assert_eq!(history.worker_id, implementer.worker_id);
    assert!(
        history
            .items
            .iter()
            .any(|item| item.kind == AgentTeamWorkerItemKind::UserFollowup
                && item.text.contains("missing edge case")),
        "{history:?}"
    );
    let turns = rig
        .submit(
            "turns-while-disabled",
            Command::AgentTeamWorkerTurns(AgentTeamWorkerTurnsParams {
                thread_id: rig.thread_id.clone(),
                worker_id: reviewer.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(turns.status, CommandStatus::Accepted);
    let turns: AgentTeamWorkerTurnsResult =
        serde_json::from_value(turns.data).expect("worker turns");
    assert_eq!(turns.worker_id, reviewer.worker_id);
    assert_eq!(turns.turns.len(), 2);
    assert_eq!(turns.turns[0].ordinal, 1);
    assert!(
        turns.turns[0]
            .assistant_message
            .as_deref()
            .is_some_and(|text| text.contains("VERDICT: changes_requested"))
    );
    assert_eq!(turns.turns[1].ordinal, 2);
    assert!(
        turns.turns[1]
            .assistant_message
            .as_deref()
            .is_some_and(|text| text.contains("VERDICT: approved"))
    );
    assert!(turns.hot.is_none());

    // Re-enabling restores dispatch/listing and the full chain stays intact.
    rig.active.store(true, Ordering::SeqCst);
    let agents = rig
        .submit(
            "agents-after-reenable",
            Command::AgentTeamAgentList(AgentTeamAgentListParams::default()),
        )
        .await;
    assert_eq!(agents.status, CommandStatus::Accepted);
    let remained = rig
        .storage
        .get_agent_team_worker(&implementer.worker_id)
        .await
        .expect("worker lookup")
        .expect("implementer worker");
    assert_eq!(
        remained.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    assert_eq!(
        remained
            .total_usage
            .as_ref()
            .map(|usage| usage.total_tokens),
        Some(140)
    );
    rig.handle.shutdown().await;
}
