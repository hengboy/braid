//! Runtime integration tests for Agent Team worktree isolation, merge checkpoints and discard.
//!
//! The real Git implementation lives behind `GitWorkspacePort`, so this crate uses an in-memory
//! filesystem stub and keeps the `braid-core` dependency boundary intact.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::ports::{
    AgentTeamWorktreeMergeRequest, CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome,
    CheckpointRestoreRequest, CheckpointSnapshot, GitWorkspacePort, PortError, ProviderRegistry,
    WorktreeFinishOutcome, WorktreeFinishRequest, WorktreeMergeOutcome, WorktreeMergeRequest,
    WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamPermissionPolicy, AgentTeamTaskPacket, AgentTeamTriggerSource,
    AgentTeamWorkerItemKind, AgentTeamWorkerStatus, AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::{InteractionMode, PermissionMode, WorkspaceKind, WorkspaceStatus};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    AgentTeamWorkerFollowupParams, AgentTeamWorkerRetryParams, AgentTeamWorkerSpawnParams,
    AgentTeamWorkerSpawnResult, AgentTeamWorkerSpawnTarget, AgentTeamWorktreeDiscardParams,
    AgentTeamWorktreeMergeParams, AgentTeamWorktreeMergeResult, Command, CommandEnvelope,
    CommandStatus, ThreadCreateParams,
};
use tempfile::TempDir;
use tokio::sync::Notify;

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

#[derive(Default)]
struct GitCalls {
    created: Vec<WorktreeRequest>,
    merged: Vec<WorktreeMergeRequest>,
    agent_team_merged: Vec<AgentTeamWorktreeMergeRequest>,
    removed: Vec<(String, PathBuf, bool)>,
    checkpoints: Vec<CheckpointRequest>,
}

struct FakeGit {
    root: PathBuf,
    calls: Mutex<GitCalls>,
    create_unavailable: Mutex<bool>,
    merge_conflict: Mutex<bool>,
    merge_started: Mutex<Option<Arc<Notify>>>,
    merge_release: Mutex<Option<Arc<Notify>>>,
}

impl FakeGit {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            calls: Mutex::new(GitCalls::default()),
            create_unavailable: Mutex::new(false),
            merge_conflict: Mutex::new(false),
            merge_started: Mutex::new(None),
            merge_release: Mutex::new(None),
        }
    }

    fn set_create_unavailable(&self, unavailable: bool) {
        *self.create_unavailable.lock().unwrap() = unavailable;
    }

    fn set_merge_conflict(&self, conflict: bool) {
        *self.merge_conflict.lock().unwrap() = conflict;
    }

    fn gate_merges(&self) -> (Arc<Notify>, Arc<Notify>) {
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.merge_started.lock().unwrap() = Some(started.clone());
        *self.merge_release.lock().unwrap() = Some(release.clone());
        (started, release)
    }

    fn calls(&self) -> GitCalls {
        let calls = self.calls.lock().unwrap();
        GitCalls {
            created: calls.created.clone(),
            merged: calls.merged.clone(),
            agent_team_merged: calls.agent_team_merged.clone(),
            removed: calls.removed.clone(),
            checkpoints: calls.checkpoints.clone(),
        }
    }
}

#[async_trait]
impl GitWorkspacePort for FakeGit {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<braid_core::ports::WorktreeCheckout, PortError> {
        if *self.create_unavailable.lock().unwrap() {
            return Err(PortError::git_unavailable("not a Git repository"));
        }
        self.calls.lock().unwrap().created.push(request.clone());
        let path = self.root.join(format!("wt-{}", request.workspace_id));
        std::fs::create_dir_all(&path).expect("fake worktree dir");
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
        project_id: &str,
        worktree_path: &Path,
        force: bool,
    ) -> Result<(), PortError> {
        self.calls.lock().unwrap().removed.push((
            project_id.to_owned(),
            worktree_path.to_path_buf(),
            force,
        ));
        if worktree_path.exists() {
            std::fs::remove_dir_all(worktree_path).map_err(|error| {
                PortError::new(
                    ErrorCode::Internal,
                    format!("remove fake worktree failed: {error}"),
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
        self.calls.lock().unwrap().merged.push(request);
        if *self.merge_conflict.lock().unwrap() {
            return Err(PortError::new(
                ErrorCode::WorktreeConflict,
                "automatic merge failed",
            ));
        }
        Ok(WorktreeMergeOutcome {
            merged_commit_sha: "merged-sha".to_owned(),
        })
    }

    async fn merge_agent_team_worktree(
        &self,
        request: AgentTeamWorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        {
            let mut calls = self.calls.lock().unwrap();
            calls.agent_team_merged.push(request.clone());
            calls.merged.push(WorktreeMergeRequest {
                project_id: request.project_id,
                worktree_path: request.worktree_path,
                merge_target_branch: request.merge_target_branch,
            });
        }
        let started = self.merge_started.lock().unwrap().clone();
        if let Some(started) = started {
            started.notify_one();
        }
        let release = self.merge_release.lock().unwrap().clone();
        if let Some(release) = release {
            release.notified().await;
        }
        if *self.merge_conflict.lock().unwrap() {
            return Err(PortError::new(
                ErrorCode::WorktreeConflict,
                "automatic merge failed",
            ));
        }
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
            .unwrap()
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
        self.calls.lock().unwrap().checkpoints.push(request.clone());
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
    handle: RuntimeHandle,
    thread_id: String,
    project_root: PathBuf,
    parent_workspace_id: String,
    alpha: Arc<MockProvider>,
    git: Arc<FakeGit>,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let alpha = Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()));
        let providers = vec![alpha.clone()];
        let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(providers));
        let git = Arc::new(FakeGit::new(dir.path().join("worktrees")));
        let ports = RuntimePorts {
            git: git.clone(),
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
        .expect("runtime spawn");
        let project_root = dir.path().join("repo");
        std::fs::create_dir_all(&project_root).expect("project root");
        let project_id = storage
            .create_project(
                "Agent Team Worktree Runtime",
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
                    project_id: project_id.clone(),
                    title: "Parent".to_owned(),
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
        let disable_feedback = handle
            .submit(envelope(
                "policy-default-feedback",
                Command::AgentTeamPolicyUpdate(braid_protocol::rpc::AgentTeamPolicyUpdateParams {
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
            project_root,
            parent_workspace_id: thread.workspace_id,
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

    fn spawn_command(&self, targets: Vec<AgentTeamWorkerSpawnTarget>) -> Command {
        Command::AgentTeamWorkerSpawn(AgentTeamWorkerSpawnParams {
            thread_id: self.thread_id.clone(),
            parent_turn_id: None,
            trigger_source: AgentTeamTriggerSource::LeadMcp,
            permission_mode: None,
            targets,
        })
    }
}

fn target(permission: AgentTeamPermissionPolicy, goal: &str) -> AgentTeamWorkerSpawnTarget {
    AgentTeamWorkerSpawnTarget {
        agent_id: None,
        provider: Some("alpha".to_owned()),
        model: Some("m".to_owned()),
        reasoning_effort: None,
        permission_policy: Some(permission),
        isolation_mode: None,
        title: None,
        auto_feedback: None,
        direction: None,
        stage_id: None,
        task_packet: AgentTeamTaskPacket {
            goal: goal.to_owned(),
            ..Default::default()
        },
    }
}

fn spawn_runs(response: &braid_protocol::rpc::CommandResponse) -> AgentTeamWorkerSpawnResult {
    serde_json::from_value(response.data.clone()).expect("spawn result")
}

async fn wait_run_terminal(
    rig: &Rig,
    worker_id: &str,
) -> braid_protocol::agent_team::AgentTeamWorkerSummary {
    rig.handle
        .wait_agent_team_workers(
            &rig.thread_id,
            std::slice::from_ref(&worker_id.to_owned()),
            Duration::from_secs(5),
        )
        .await
        .expect("run terminal")
        .remove(0)
}

async fn spawn_isolated_run(
    rig: &Rig,
    command_id: &str,
) -> braid_protocol::agent_team::AgentTeamWorkerSummary {
    rig.alpha.queue_turn(MockTurnScript::default());
    let response = rig
        .submit(
            command_id,
            rig.spawn_command(vec![target(
                AgentTeamPermissionPolicy::IsolatedWrite,
                "isolated task",
            )]),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_runs(&response).workers.remove(0);
    assert_eq!(run.isolation_mode, AgentTeamIsolationMode::IsolatedWorktree);
    wait_run_terminal(rig, &run.worker_id).await
}

#[tokio::test]
async fn single_write_shares_parent_workspace_while_concurrent_writes_isolate() {
    let rig = Rig::new().await;

    rig.alpha.queue_turn(MockTurnScript::default());
    let single = rig
        .submit(
            "spawn-single-write",
            rig.spawn_command(vec![target(
                AgentTeamPermissionPolicy::AutoWrite,
                "single writer",
            )]),
        )
        .await;
    assert_eq!(single.status, CommandStatus::Accepted);
    let single_run = spawn_runs(&single).workers.remove(0);
    assert_eq!(
        single_run.isolation_mode,
        AgentTeamIsolationMode::SharedWrite
    );
    let completed = wait_run_terminal(&rig, &single_run.worker_id).await;
    assert_eq!(completed.workspace_id, rig.parent_workspace_id);
    assert_eq!(
        completed.worktree_merge_state,
        AgentTeamWorktreeMergeState::None
    );
    assert!(rig.git.calls().created.is_empty());
    let parent_context = rig
        .alpha
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == completed.worker_id)
        .expect("single write context");
    assert_eq!(
        parent_context.cwd.canonicalize().expect("parent cwd"),
        rig.project_root.canonicalize().expect("project root")
    );

    rig.alpha.queue_turn(MockTurnScript::default());
    rig.alpha.queue_turn(MockTurnScript::default());
    let concurrent = rig
        .submit(
            "spawn-concurrent-writes",
            rig.spawn_command(vec![
                target(AgentTeamPermissionPolicy::AutoWrite, "writer one"),
                target(AgentTeamPermissionPolicy::AutoWrite, "writer two"),
            ]),
        )
        .await;
    assert_eq!(concurrent.status, CommandStatus::Accepted);
    let runs = spawn_runs(&concurrent).workers;
    assert_eq!(runs.len(), 2);
    assert!(
        runs.iter()
            .all(|run| run.isolation_mode == AgentTeamIsolationMode::IsolatedWorktree)
    );
    let mut isolated = Vec::new();
    for run in runs {
        let finished = wait_run_terminal(&rig, &run.worker_id).await;
        assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
        assert_eq!(
            finished.worktree_merge_state,
            AgentTeamWorktreeMergeState::Pending
        );
        assert_ne!(finished.workspace_id, rig.parent_workspace_id);
        assert!(
            finished
                .worktree_branch
                .as_deref()
                .is_some_and(|branch| branch.starts_with("braid/agent-team-"))
        );
        let workspace = rig
            .storage
            .get_workspace(&finished.workspace_id)
            .await
            .expect("workspace lookup")
            .expect("child workspace");
        assert_eq!(workspace.kind, WorkspaceKind::Worktree);
        assert_eq!(workspace.status, WorkspaceStatus::Active);
        assert_eq!(workspace.base_branch.as_deref(), Some("main"));
        let context = rig
            .alpha
            .contexts()
            .into_iter()
            .find(|context| context.turn_id == finished.worker_id)
            .expect("isolated context");
        assert_eq!(
            context.cwd.canonicalize().expect("child cwd"),
            PathBuf::from(&workspace.worktree_path)
                .canonicalize()
                .expect("workspace path")
        );
        isolated.push(PathBuf::from(workspace.worktree_path));
    }
    assert_ne!(isolated[0], isolated[1]);
    assert_eq!(rig.git.calls().created.len(), 2);
    assert!(rig.git.calls().created.iter().all(|request| {
        request
            .thread_id
            .starts_with(braid_core::ports::AGENT_TEAM_WORKTREE_ID_PREFIX)
    }));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn clean_merge_checkpoints_parent_then_cleans_child_workspace() {
    let rig = Rig::new().await;
    let run = spawn_isolated_run(&rig, "spawn-merge-clean").await;
    assert_eq!(run.status, AgentTeamWorkerStatus::Completed);
    let child_workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    let parent_workspace = rig
        .storage
        .get_workspace(&rig.parent_workspace_id)
        .await
        .expect("lookup")
        .expect("parent workspace");

    let response = rig
        .submit(
            "merge-clean",
            Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    let result: AgentTeamWorktreeMergeResult =
        serde_json::from_value(response.data).expect("merge result");
    assert!(result.merged);
    assert!(result.conflict.is_none());
    let checkpoint_id = result.checkpoint_id.clone().expect("checkpoint id");
    assert_eq!(
        result.worker.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    assert!(result.worker.merge_conflict.is_none());

    let calls = rig.git.calls();
    assert_eq!(calls.checkpoints.len(), 1);
    assert_eq!(calls.checkpoints[0].checkpoint_id, checkpoint_id);
    assert_eq!(
        calls.checkpoints[0].worktree_path,
        PathBuf::from(&parent_workspace.worktree_path)
    );
    assert_eq!(calls.merged.len(), 1);
    assert_eq!(
        calls.merged[0].worktree_path,
        PathBuf::from(&child_workspace.worktree_path)
    );
    assert_eq!(calls.merged[0].merge_target_branch, "main");
    assert_eq!(calls.agent_team_merged.len(), 1);
    assert_eq!(
        calls.agent_team_merged[0].target_worktree_path,
        PathBuf::from(&parent_workspace.worktree_path)
    );
    assert_eq!(calls.removed.len(), 1);
    assert_eq!(
        calls.removed[0].1,
        PathBuf::from(&child_workspace.worktree_path)
    );
    assert!(calls.removed[0].2, "merged worktree cleanup is forced");

    let checkpoint = rig
        .storage
        .get_checkpoint(&checkpoint_id)
        .await
        .expect("checkpoint lookup")
        .expect("checkpoint row");
    assert_eq!(checkpoint.thread_id, rig.thread_id);
    let stored = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("run lookup")
        .expect("run");
    assert_eq!(
        stored.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    assert!(stored.merge_conflict.is_none());
    let cleaned = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("workspace lookup")
        .expect("child workspace");
    assert_eq!(cleaned.status, WorkspaceStatus::Cleaned);
    assert!(!child_workspace.worktree_path.is_empty());
    assert!(!Path::new(&child_workspace.worktree_path).exists());
    let events = rig
        .storage
        .events_after(&format!("thread:{}", rig.thread_id), 0, i64::MAX)
        .await
        .expect("events");
    assert!(events.iter().any(|entry| matches!(
        &entry.event,
        braid_protocol::domain::ServerEvent::AgentTeamWorkerUpdated { worker }
            if worker.worker_id == stored.worker_id
                && worker.worktree_merge_state == AgentTeamWorktreeMergeState::Merged
    )));
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn conflicting_merge_preserves_child_worktree_and_records_conflict() {
    let rig = Rig::new().await;
    let run = spawn_isolated_run(&rig, "spawn-merge-conflict").await;
    let child_workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    rig.git.set_merge_conflict(true);

    let response = rig
        .submit(
            "merge-conflict",
            Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    let result: AgentTeamWorktreeMergeResult =
        serde_json::from_value(response.data).expect("merge result");
    assert!(!result.merged);
    let conflict = result.conflict.clone().expect("conflict");
    assert_eq!(conflict.target_branch, "main");
    assert!(result.checkpoint_id.is_some());
    assert_eq!(
        result.worker.worktree_merge_state,
        AgentTeamWorktreeMergeState::Conflict
    );
    assert_eq!(result.worker.merge_conflict, Some(conflict));

    let calls = rig.git.calls();
    assert_eq!(calls.checkpoints.len(), 1, "checkpoint precedes merge");
    assert_eq!(calls.merged.len(), 1);
    assert!(
        calls.removed.is_empty(),
        "conflicting merge keeps the child worktree"
    );
    let stored = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(
        stored.worktree_merge_state,
        AgentTeamWorktreeMergeState::Conflict
    );
    assert!(stored.merge_conflict.is_some());
    let workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    assert_eq!(workspace.status, WorkspaceStatus::Active);
    assert!(Path::new(&child_workspace.worktree_path).is_dir());
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn discard_force_removes_worktree_and_marks_run_discarded() {
    let rig = Rig::new().await;
    let run = spawn_isolated_run(&rig, "spawn-discard").await;
    let child_workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");

    let response = rig
        .submit(
            "discard-run",
            Command::AgentTeamWorktreeDiscard(AgentTeamWorktreeDiscardParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
            }),
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    let updated = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(
        updated.worktree_merge_state,
        AgentTeamWorktreeMergeState::Discarded
    );
    let calls = rig.git.calls();
    assert_eq!(calls.removed.len(), 1);
    assert_eq!(
        calls.removed[0].1,
        PathBuf::from(&child_workspace.worktree_path)
    );
    assert!(
        calls.removed[0].2,
        "discard removes the worktree with force"
    );
    assert!(!Path::new(&child_workspace.worktree_path).exists());
    let workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    assert_eq!(workspace.status, WorkspaceStatus::Cleaned);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn unavailable_git_falls_back_to_shared_write_with_system_note() {
    let rig = Rig::new().await;
    rig.git.set_create_unavailable(true);
    rig.alpha.queue_turn(MockTurnScript::default());
    let response = rig
        .submit(
            "spawn-fallback",
            rig.spawn_command(vec![target(
                AgentTeamPermissionPolicy::IsolatedWrite,
                "fallback task",
            )]),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let run = spawn_runs(&response).workers.remove(0);
    let finished = wait_run_terminal(&rig, &run.worker_id).await;
    assert_eq!(finished.status, AgentTeamWorkerStatus::Completed);
    assert_eq!(finished.isolation_mode, AgentTeamIsolationMode::SharedWrite);
    assert_eq!(finished.workspace_id, rig.parent_workspace_id);
    assert_eq!(
        finished.worktree_merge_state,
        AgentTeamWorktreeMergeState::None
    );
    let (items, _) = rig
        .storage
        .list_agent_team_worker_items(&run.worker_id, 0, 100)
        .await
        .expect("items");
    assert!(
        items
            .iter()
            .any(|item| item.kind == AgentTeamWorkerItemKind::SystemNote
                && item.text.contains("falling back to shared write"))
    );
    let context = rig
        .alpha
        .contexts()
        .into_iter()
        .find(|context| context.turn_id == finished.worker_id)
        .expect("context");
    assert_eq!(
        context.cwd.canonicalize().expect("cwd"),
        rig.project_root.canonicalize().expect("project root")
    );
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn thread_delete_removes_leftover_agent_team_worktrees() {
    let rig = Rig::new().await;
    let run = spawn_isolated_run(&rig, "spawn-delete-cleanup").await;
    let child_workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    assert!(Path::new(&child_workspace.worktree_path).is_dir());

    let response = rig
        .submit(
            "delete-thread",
            Command::ThreadDelete {
                thread_id: rig.thread_id.clone(),
            },
        )
        .await;
    assert_eq!(
        response.status,
        CommandStatus::Accepted,
        "{:?}",
        response.error
    );
    assert!(!Path::new(&child_workspace.worktree_path).exists());
    let calls = rig.git.calls();
    assert!(
        calls
            .removed
            .iter()
            .any(|removed| { removed.1 == Path::new(&child_workspace.worktree_path) && removed.2 })
    );
    let workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    assert_eq!(workspace.status, WorkspaceStatus::Cleaned);
    assert_eq!(workspace.workspace_id, child_workspace.workspace_id);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn merge_in_progress_blocks_retry_followup_discard_and_thread_delete() {
    let rig = Rig::new().await;
    let run = spawn_isolated_run(&rig, "spawn-merge-race").await;
    let (started, release) = rig.git.gate_merges();
    let handle = rig.handle.clone();
    let thread_id = rig.thread_id.clone();
    let worker_id = run.worker_id.clone();
    let merge_task = tokio::spawn(async move {
        handle
            .submit(envelope(
                "merge-race",
                Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                    thread_id,
                    worker_id,
                }),
            ))
            .await
    });
    started.notified().await;

    let followup = rig
        .handle
        .submit(envelope(
            "followup-during-merge",
            Command::AgentTeamWorkerFollowup(AgentTeamWorkerFollowupParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                text: "wait".to_owned(),
            }),
        ))
        .await;
    assert!(
        matches!(
            followup,
            Err(CoreError::InvalidRequest(ref message))
                if message == "agent_team worktree merge in progress"
        ),
        "unexpected followup error: {followup:?}"
    );

    let retry = rig
        .handle
        .submit(envelope(
            "retry-during-merge",
            Command::AgentTeamWorkerRetry(AgentTeamWorkerRetryParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
                provider: None,
                model: None,
                reasoning_effort: None,
            }),
        ))
        .await;
    assert!(
        matches!(
            retry,
            Err(CoreError::InvalidRequest(ref message))
                if message == "agent_team worktree merge in progress"
        ),
        "unexpected retry error: {retry:?}"
    );

    let discard = rig
        .handle
        .submit(envelope(
            "discard-during-merge",
            Command::AgentTeamWorktreeDiscard(AgentTeamWorktreeDiscardParams {
                thread_id: rig.thread_id.clone(),
                worker_id: run.worker_id.clone(),
            }),
        ))
        .await;
    assert!(
        matches!(
            discard,
            Err(CoreError::InvalidRequest(ref message))
                if message == "agent_team worktree merge in progress"
        ),
        "unexpected discard error: {discard:?}"
    );

    let delete = rig
        .submit(
            "delete-during-merge",
            Command::ThreadDelete {
                thread_id: rig.thread_id.clone(),
            },
        )
        .await;
    assert_eq!(delete.status, CommandStatus::Rejected);
    let error = delete.error.expect("delete rejection");
    assert_eq!(error.code, ErrorCode::InvalidState);
    assert!(
        error.message.contains("merge"),
        "unexpected delete message: {}",
        error.message
    );

    release.notify_one();
    let merge_response = merge_task
        .await
        .expect("merge task join")
        .expect("merge command answered");
    assert_eq!(
        merge_response.status,
        CommandStatus::Accepted,
        "{:?}",
        merge_response.error
    );
    let result: AgentTeamWorktreeMergeResult =
        serde_json::from_value(merge_response.data).expect("merge result");
    assert!(result.merged);
    rig.handle.shutdown().await;
}

#[tokio::test]
async fn stale_agent_team_run_state_rejects_merge_finish_without_overwriting() {
    let rig = Rig::new().await;
    let run = spawn_isolated_run(&rig, "spawn-merge-stale").await;
    let child_workspace = rig
        .storage
        .get_workspace(&run.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    let (started, release) = rig.git.gate_merges();
    let handle = rig.handle.clone();
    let thread_id = rig.thread_id.clone();
    let worker_id = run.worker_id.clone();
    let merge_task = tokio::spawn(async move {
        handle
            .submit(envelope(
                "merge-stale",
                Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                    thread_id,
                    worker_id,
                }),
            ))
            .await
    });
    started.notified().await;

    rig.storage
        .execute_write(&format!(
            "UPDATE proj_agent_team_workers SET status = 'cancelled' WHERE worker_id = '{}'",
            run.worker_id
        ))
        .await
        .expect("mutate run while merge is in flight");
    release.notify_one();
    let response = merge_task
        .await
        .expect("merge task join")
        .expect("merge command answered");
    assert_eq!(response.status, CommandStatus::Rejected);
    let error = response.error.expect("stale rejection");
    assert_eq!(error.code, ErrorCode::InvalidState);

    let stored = rig
        .storage
        .get_agent_team_worker(&run.worker_id)
        .await
        .expect("lookup")
        .expect("run");
    assert_eq!(stored.status, AgentTeamWorkerStatus::Cancelled);
    assert_eq!(
        stored.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending,
        "stale merge completion must not overwrite the newer run state"
    );
    let workspace = rig
        .storage
        .get_workspace(&child_workspace.workspace_id)
        .await
        .expect("lookup")
        .expect("child workspace");
    assert_eq!(
        workspace.status,
        WorkspaceStatus::Active,
        "stale merge completion must not mark the child workspace cleaned"
    );
    rig.handle.shutdown().await;
}
