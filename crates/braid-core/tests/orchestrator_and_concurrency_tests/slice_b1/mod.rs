use super::*;

use async_trait::async_trait;

use std::collections::HashSet;

use std::path::PathBuf;

use braid_core::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    GitWorkspacePort, PortError, QuickActionRunnerPort, QuickActionSpawnRequest,
    WorkspaceWatcherPort, WorktreeCheckout, WorktreeFinishOutcome, WorktreeFinishRequest,
    WorktreeMergeOutcome, WorktreeMergeRequest, WorktreeRenameOutcome, WorktreeRenameRequest,
    WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};

use braid_core::runtime::RuntimePorts;

use braid_core::runtime::event_bus::thread_stream_id;

use braid_core::storage::ActionApprovalRecord;

use braid_protocol::domain::{
    ActionApprovalStatus, MergeConflict, PromoteDispatchOutcome, PromoteToSteerResult,
    QueueReorderResult, RestoreMode, Turn, Workspace, WorkspaceCleanResult, WorkspaceFinishResult,
    WorkspaceKind, WorkspaceMergeResult, WorkspaceMode, WorkspaceReopenResult, WorkspaceStatus,
};

use braid_protocol::error::ErrorCode;

use braid_protocol::rpc::EventEnvelope;

use tokio::sync::broadcast;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum MergeBehavior {
    #[default]
    Success,
    Dirty,
    Conflict,
    NotFound,
    InvalidState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum RemoveBehavior {
    #[default]
    Success,
    Dirty,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum ReopenBehavior {
    #[default]
    Success,
    Conflict,
}

#[derive(Clone, Default)]
pub(super) struct PortCalls {
    pub(super) watched: Vec<(String, PathBuf)>,
    pub(super) unwatched: Vec<String>,
    pub(super) touched: Vec<String>,
    pub(super) merged: Vec<WorktreeMergeRequest>,
    pub(super) finished: Vec<WorktreeFinishRequest>,
    pub(super) removed: Vec<(String, PathBuf, bool)>,
    pub(super) reopened: Vec<WorktreeReopenRequest>,
    pub(super) renamed: Vec<WorktreeRenameRequest>,
    pub(super) worktrees: Vec<WorktreeRequest>,
    pub(super) spawned: Vec<QuickActionSpawnRequest>,
    pub(super) closed: Vec<String>,
    pub(super) purged: Vec<String>,
    running: HashSet<String>,
    exited: HashSet<String>,
}

#[derive(Default)]
pub(super) struct FakePorts {
    calls: Arc<Mutex<PortCalls>>,
    merge_behavior: Arc<Mutex<MergeBehavior>>,
    remove_behavior: Arc<Mutex<RemoveBehavior>>,
    reopen_behavior: Arc<Mutex<ReopenBehavior>>,
    finish_clean: Arc<Mutex<bool>>,
    b2: Arc<Mutex<B2Calls>>,
    b2_behavior: Arc<Mutex<B2Behavior>>,
    b2_storage: Arc<Mutex<Option<Storage>>>,
    git_delay_ms: Arc<Mutex<u64>>,
}

impl FakePorts {
    fn set_merge(&self, behavior: MergeBehavior) {
        *self.merge_behavior.lock().unwrap() = behavior;
    }
    fn set_remove(&self, behavior: RemoveBehavior) {
        *self.remove_behavior.lock().unwrap() = behavior;
    }
    fn set_reopen(&self, behavior: ReopenBehavior) {
        *self.reopen_behavior.lock().unwrap() = behavior;
    }
    fn set_finish_clean(&self, clean: bool) {
        *self.finish_clean.lock().unwrap() = clean;
    }
    fn set_git_delay_ms(&self, delay_ms: u64) {
        *self.git_delay_ms.lock().unwrap() = delay_ms;
    }
    fn set_running(&self, workspace_id: &str) {
        self.calls
            .lock()
            .unwrap()
            .running
            .insert(workspace_id.to_owned());
    }
    fn set_exited(&self, workspace_id: &str) {
        self.calls
            .lock()
            .unwrap()
            .exited
            .insert(workspace_id.to_owned());
    }
    pub(super) fn calls(&self) -> PortCalls {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl GitWorkspacePort for FakePorts {
    async fn create_worktree(
        &self,
        request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError> {
        let delay_ms = *self.git_delay_ms.lock().unwrap();
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        self.calls.lock().unwrap().worktrees.push(request.clone());
        Ok(WorktreeCheckout {
            branch_name: braid_core::worktree_naming::placeholder_branch_name(&request.thread_id),
            worktree_path: request.repository_root.join("worktree"),
            base_branch: request
                .base_branch
                .clone()
                .unwrap_or_else(|| "main".to_owned()),
        })
    }

    async fn rename_worktree(
        &self,
        request: WorktreeRenameRequest,
    ) -> Result<WorktreeRenameOutcome, PortError> {
        self.calls.lock().unwrap().renamed.push(request.clone());
        let directory =
            braid_core::worktree_naming::worktree_directory_name(&request.proposed_branch);
        let worktree_path = request
            .worktree_path
            .parent()
            .map(|parent| parent.join(&directory))
            .unwrap_or_else(|| PathBuf::from(&directory));
        std::fs::create_dir_all(&worktree_path).expect("renamed worktree directory");
        Ok(WorktreeRenameOutcome {
            branch_name: request.proposed_branch,
            worktree_path,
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
        if *self.remove_behavior.lock().unwrap() == RemoveBehavior::Dirty {
            return Err(PortError::new(ErrorCode::DirtyWorktree, "dirty source"));
        }
        Ok(())
    }

    async fn ensure_worktree_locked(
        &self,
        _project_id: &str,
        _worktree_path: &Path,
        _reason: &str,
    ) -> Result<(), PortError> {
        Ok(())
    }

    async fn reopen_worktree(
        &self,
        request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, PortError> {
        self.calls.lock().unwrap().reopened.push(request.clone());
        if *self.reopen_behavior.lock().unwrap() == ReopenBehavior::Conflict {
            return Err(PortError::new(
                ErrorCode::WorktreeConflict,
                "branch is checked out in another worktree",
            ));
        }
        Ok(WorktreeReopenOutcome {
            branch_name: request.branch_name,
            worktree_path: request.worktree_path,
            branch_recreated: false,
            branch_integrated: true,
            created: true,
        })
    }

    async fn merge_worktree(
        &self,
        request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        let delay_ms = *self.git_delay_ms.lock().unwrap();
        if delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        }
        self.calls.lock().unwrap().merged.push(request);
        match *self.merge_behavior.lock().unwrap() {
            MergeBehavior::Success => Ok(WorktreeMergeOutcome {
                merged_commit_sha: "merge-sha".to_owned(),
            }),
            MergeBehavior::Dirty => Err(PortError::new(ErrorCode::DirtyWorktree, "dirty source")),
            MergeBehavior::Conflict => Err(PortError::new(
                ErrorCode::WorktreeConflict,
                "merge conflict",
            )),
            MergeBehavior::NotFound => Err(PortError::not_found("missing branch")),
            MergeBehavior::InvalidState => Err(PortError::invalid_state("wrong main checkout")),
        }
    }

    async fn finish_worktree(
        &self,
        request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError> {
        self.calls.lock().unwrap().finished.push(request);
        match *self.merge_behavior.lock().unwrap() {
            MergeBehavior::Success => Ok(WorktreeFinishOutcome {
                commit_sha: (!*self.finish_clean.lock().unwrap()).then(|| "commit-sha".to_owned()),
                merged_commit_sha: "merge-sha".to_owned(),
            }),
            MergeBehavior::Dirty => Err(PortError::new(ErrorCode::DirtyWorktree, "dirty source")),
            MergeBehavior::Conflict => Err(PortError::new(
                ErrorCode::WorktreeConflict,
                "merge conflict",
            )),
            MergeBehavior::NotFound => Err(PortError::not_found("missing branch")),
            MergeBehavior::InvalidState => Err(PortError::invalid_state("wrong main checkout")),
        }
    }

    async fn create_checkpoint(
        &self,
        request: CheckpointRequest,
    ) -> Result<braid_core::ports::CheckpointSnapshot, PortError> {
        self.b2.lock().unwrap().created.push(request);
        Ok(braid_core::ports::CheckpointSnapshot {
            git_ref: "refs/braid/checkpoints/test".to_owned(),
            commit_sha: "checkpoint-sha".to_owned(),
            skipped_files: self.b2_behavior.lock().unwrap().skipped.clone(),
        })
    }

    async fn restore_checkpoint(
        &self,
        request: CheckpointRestoreRequest,
    ) -> Result<CheckpointRestoreOutcome, PortError> {
        self.b2.lock().unwrap().restored.push(request);
        Ok(self
            .b2_behavior
            .lock()
            .unwrap()
            .restore_outcome
            .clone()
            .unwrap_or_default())
    }

    async fn delete_checkpoint(&self, request: CheckpointDeletion) -> Result<(), PortError> {
        if self.b2_behavior.lock().unwrap().delete_fails {
            return Err(PortError::new(
                ErrorCode::Internal,
                "checkpoint ref deletion failed",
            ));
        }
        let checkpoint_id = request
            .git_ref
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        let maybe_storage = self.b2_storage.lock().unwrap().clone();
        let row_present = match maybe_storage {
            Some(storage) => storage
                .get_checkpoint(&checkpoint_id)
                .await
                .ok()
                .flatten()
                .is_some(),
            None => true,
        };
        self.b2.lock().unwrap().deleted.push((request, row_present));
        Ok(())
    }
}

#[async_trait]
impl WorkspaceWatcherPort for FakePorts {
    async fn watch(&self, workspace_id: &str, path: &Path) -> Result<(), PortError> {
        self.calls
            .lock()
            .unwrap()
            .watched
            .push((workspace_id.to_owned(), path.to_path_buf()));
        Ok(())
    }

    async fn unwatch(&self, workspace_id: &str) -> Result<(), PortError> {
        self.calls
            .lock()
            .unwrap()
            .unwatched
            .push(workspace_id.to_owned());
        Ok(())
    }

    async fn touch(&self, workspace_id: &str) -> Result<(), PortError> {
        self.calls
            .lock()
            .unwrap()
            .touched
            .push(workspace_id.to_owned());
        Ok(())
    }
}

#[async_trait]
impl QuickActionRunnerPort for FakePorts {
    async fn spawn_action(&self, request: QuickActionSpawnRequest) -> Result<String, PortError> {
        self.calls.lock().unwrap().spawned.push(request);
        Ok("pty-session-1".to_owned())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), PortError> {
        self.calls
            .lock()
            .unwrap()
            .closed
            .push(session_id.to_owned());
        Ok(())
    }

    async fn has_running_pty(&self, workspace_id: &str) -> Result<bool, PortError> {
        Ok(self.calls.lock().unwrap().running.contains(workspace_id))
    }

    async fn purge_exited_for_workspace(&self, workspace_id: &str) -> Result<(), PortError> {
        self.calls
            .lock()
            .unwrap()
            .purged
            .push(workspace_id.to_owned());
        Ok(())
    }
}

struct PortsRig {
    _dir: tempfile::TempDir,
    storage: Storage,
    blobs: BlobStore,
    handle: RuntimeHandle,
    provider: Arc<MockProvider>,
    ports: Arc<FakePorts>,
    pid: String,
    main_ws: String,
    wt_ws: String,
    tid: String,
}

impl PortsRig {
    async fn new(capabilities: ProviderCapabilities, script: Option<MockTurnScript>) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let provider = Arc::new(MockProvider::new("codex", capabilities));
        if let Some(script) = script {
            provider.queue_turn(script);
        }
        let registry: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let ports = Arc::new(FakePorts::default());
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs.clone(),
            RuntimeConfig::default(),
            RuntimePorts {
                git: ports.clone() as Arc<dyn GitWorkspacePort>,
                watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
                quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
                ..RuntimePorts::default()
            },
        )
        .await
        .expect("runtime should spawn with injected ports");
        let pid = project(&storage).await;
        let main_ws = storage
            .list_workspaces(&pid)
            .await
            .expect("workspaces")
            .into_iter()
            .find(|workspace| workspace.kind == WorkspaceKind::Main)
            .expect("main workspace")
            .workspace_id;
        let wt_ws = "ws-worktree".to_owned();
        // A dispatched turn runs in this directory, so the fixture models a live checkout.
        let wt_path = dir.path().join("worktree");
        std::fs::create_dir_all(&wt_path).expect("worktree directory");
        storage
                .execute_write(&format!(
                    "INSERT INTO proj_workspaces \
                     (workspace_id, project_id, kind, status, branch_name, worktree_path, \
                      created_at, updated_at, base_branch) VALUES \
                     ('{wt_ws}', '{pid}', 'worktree', 'active', 'braid/demo-12345678', '{}', {}, {}, 'main')",
                    wt_path.to_string_lossy(),
                    now_ms(),
                    now_ms()
                ))
                .await
                .expect("insert worktree workspace");
        let tid = create_thread(
            &handle,
            "thread-create-main",
            &pid,
            "codex",
            PermissionMode::Supervised,
            InteractionMode::Normal,
        )
        .await;
        Self {
            _dir: dir,
            storage,
            blobs,
            handle,
            provider,
            ports,
            pid,
            main_ws,
            wt_ws,
            tid,
        }
    }

    async fn submit(&self, id: &str, command: Command) -> CommandResponse {
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("submit")
    }

    fn merge(&self, branch: Option<&str>) -> Command {
        Command::WorkspaceMerge {
            project_id: self.pid.clone(),
            workspace_id: self.wt_ws.clone(),
            merge_target_branch: branch.map(str::to_owned),
        }
    }

    fn clean(&self, force: bool) -> Command {
        Command::WorkspaceClean {
            project_id: self.pid.clone(),
            workspace_id: self.wt_ws.clone(),
            force,
        }
    }

    fn finish(&self) -> Command {
        Command::WorkspaceFinish {
            project_id: self.pid.clone(),
            workspace_id: self.wt_ws.clone(),
        }
    }

    async fn edit(
        &self,
        id: &str,
        turn_id: &str,
        text: &str,
        attachments: Vec<String>,
    ) -> CommandResponse {
        self.submit(
            id,
            Command::QueuedTurnEdit {
                thread_id: self.tid.clone(),
                turn_id: turn_id.to_owned(),
                message: UserMessage {
                    text: text.to_owned(),
                    attachments,
                },
            },
        )
        .await
    }

    async fn reorder(&self, id: &str, ids: Vec<String>) -> CommandResponse {
        self.submit(
            id,
            Command::QueuedTurnReorder {
                thread_id: self.tid.clone(),
                ordered_turn_ids: ids,
            },
        )
        .await
    }
}

fn gated_hold() -> MockTurnScript {
    MockTurnScript {
        gate_start: true,
        hold_until_cancel: true,
        ..Default::default()
    }
}

fn assert_code(response: &CommandResponse, expected: ErrorCode) {
    assert_eq!(
        response.status,
        CommandStatus::Rejected,
        "unexpected response: {response:?}"
    );
    assert_eq!(
        response.error.as_ref().expect("structured error").code,
        expected
    );
}

async fn add_thread(storage: &Storage, project_id: &str, workspace_id: &str, thread_id: &str) {
    sqlx::query(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, queue_held, last_event_seq, updated_at) \
             VALUES (?, ?, ?, 'Thread', 'idle', 'codex', 'model-a', 'supervised', 'normal', 0, 0, ?)",
        )
        .bind(thread_id)
        .bind(project_id)
        .bind(workspace_id)
        .bind(now_ms())
        .execute(storage.write_pool())
        .await
        .expect("insert thread");
}

async fn set_workspace_status(storage: &Storage, workspace_id: &str, status: WorkspaceStatus) {
    sqlx::query("UPDATE proj_workspaces SET status = ? WHERE workspace_id = ?")
        .bind(status.as_str())
        .bind(workspace_id)
        .execute(storage.write_pool())
        .await
        .expect("set workspace status");
}

// Test fixture mirrors the persisted turn-row columns; bundling them would churn dozens of call sites.
#[allow(clippy::too_many_arguments)]
async fn insert_turn(
    storage: &Storage,
    thread_id: &str,
    turn_id: &str,
    ordinal: i64,
    status: TurnStatus,
    queue_position: Option<u32>,
    staged: Option<&str>,
    text: &str,
    attachments: &[String],
) {
    let message = serde_json::to_string(&UserMessage {
        text: text.to_owned(),
        attachments: attachments.to_vec(),
    })
    .expect("message json");
    sqlx::query(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, \
              provider, model, user_message_json, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(turn_id)
        .bind(thread_id)
        .bind(ordinal)
        .bind(status.as_str())
        .bind(queue_position.map(i64::from))
        .bind(staged)
        .bind("codex")
        .bind("model-a")
        .bind(message)
        .bind(now_ms())
        .execute(storage.write_pool())
        .await
        .expect("insert turn");
}

async fn set_turn_status(storage: &Storage, turn_id: &str, status: TurnStatus) {
    sqlx::query("UPDATE proj_turns SET status = ? WHERE turn_id = ?")
        .bind(status.as_str())
        .bind(turn_id)
        .execute(storage.write_pool())
        .await
        .expect("set turn status");
}

async fn set_queue_held(storage: &Storage, thread_id: &str, held: bool) {
    sqlx::query("UPDATE proj_threads SET queue_held = ? WHERE thread_id = ?")
        .bind(i64::from(held))
        .bind(thread_id)
        .execute(storage.write_pool())
        .await
        .expect("set queue_held");
}

async fn add_approval(storage: &Storage, id: &str, project_id: &str, workspace_id: &str) {
    let record = ActionApprovalRecord {
        approval_id: id.to_owned(),
        project_id: project_id.to_owned(),
        workspace_id: workspace_id.to_owned(),
        thread_id: None,
        action_id: "fmt".to_owned(),
        canonical_commands_json: "[]".to_owned(),
        command_sha256: format!("sha-{id}"),
        status: ActionApprovalStatus::Pending,
        outcome: None,
        created_at: now_ms(),
        resolved_at: None,
    };
    storage
        .insert_action_approval(&record)
        .await
        .expect("insert approval");
}

async fn add_attachment(rig: &PortsRig, thread_id: &str, id: &str) {
    let sha = rig.blobs.put(b"attachment bytes").await.expect("blob");
    rig.storage
        .insert_attachment(
            id,
            Some(thread_id),
            &sha,
            "note.txt",
            "text/plain",
            15,
            now_ms(),
        )
        .await
        .expect("insert attachment");
}

async fn wait_status(storage: &Storage, turn_id: &str, expected: TurnStatus) -> bool {
    let storage = storage.clone();
    let turn_id = turn_id.to_owned();
    wait_until(move || {
        let storage = storage.clone();
        let id = turn_id.clone();
        async move { turn_status(&storage, &id).await == Some(expected) }
    })
    .await
}

async fn recv_event(
    rx: &mut broadcast::Receiver<EventEnvelope>,
    matches: impl Fn(&EventEnvelope) -> bool,
) -> EventEnvelope {
    for _ in 0..200 {
        if let Ok(Ok(envelope)) = tokio::time::timeout(Duration::from_millis(10), rx.recv()).await
            && matches(&envelope)
        {
            return envelope;
        }
    }
    panic!("expected event was not broadcast");
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

// Slice B2: checkpoints, GC, checkpoint restore and rollback undo, all driven through the
// public command/event/outbox boundary. Persistence is seeded with the same raw-SQL helpers
// the surrounding tests use; the fake records only observable port calls.
use braid_core::ports::AdapterError;

use braid_protocol::domain::{
    ActivityKind, CheckpointKind, CheckpointRestoreResult, CheckpointUndoResult,
};

#[derive(Clone, Default)]
struct B2Calls {
    created: Vec<CheckpointRequest>,
    restored: Vec<CheckpointRestoreRequest>,
    deleted: Vec<(CheckpointDeletion, bool)>,
}

#[derive(Clone, Default)]
struct B2Behavior {
    skipped: Vec<String>,
    restore_outcome: Option<CheckpointRestoreOutcome>,
    delete_fails: bool,
}

#[derive(Clone, Copy)]
enum RewindFailure {
    Unsupported,
    RuntimeError,
}

struct RewindProvider {
    inner: Arc<MockProvider>,
    failure: RewindFailure,
}

#[async_trait]
impl ProviderAdapter for RewindProvider {
    fn provider_id(&self) -> &'static str {
        self.inner.provider_id()
    }
    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }
    async fn probe_health(&self) -> ProviderHealth {
        self.inner.probe_health().await
    }
    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        self.inner.list_models().await
    }
    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        self.inner.start_turn(ctx, tx).await
    }
    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.inner.steer_turn(handle, input).await
    }
    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        self.inner.cancel(handle).await
    }
    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        self.inner
            .respond_approval(handle, request_id, decision)
            .await
    }
    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        self.inner
            .respond_user_input(handle, request_id, answers)
            .await
    }
    async fn fork_session(
        &self,
        session_id: &str,
        cwd: &std::path::Path,
    ) -> Result<String, AdapterError> {
        self.inner.fork_session(session_id, cwd).await
    }
    async fn rewind(&self, session_id: &str, num_turns: u64) -> Result<(), AdapterError> {
        // Record the exact num_turns through the inner mock before applying the failure, so
        // the rig can audit the count without changing any production behavior.
        self.inner.rewind(session_id, num_turns).await?;
        match self.failure {
            RewindFailure::Unsupported => Err(AdapterError::Unsupported("no rewind".to_owned())),
            RewindFailure::RuntimeError => Err(AdapterError::Io("rewind failed".to_owned())),
        }
    }
    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        self.inner.close_session(session_id).await
    }
}

struct RewindRegistry {
    provider: Arc<dyn ProviderAdapter>,
}

impl ProviderRegistry for RewindRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        (self.provider.provider_id() == provider_id).then(|| self.provider.clone())
    }
    fn summaries(&self) -> Vec<ProviderSummary> {
        Vec::new()
    }
}

async fn b2_rig_with_rewind_failure(failure: RewindFailure) -> PortsRig {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = open_storage(dir.path()).await;
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let inner = Arc::new(MockProvider::new("claude", caps(true, true, true)));
    let provider = Arc::new(RewindProvider {
        inner: inner.clone(),
        failure,
    });
    let registry: Arc<dyn ProviderRegistry> = Arc::new(RewindRegistry {
        provider: provider.clone() as Arc<dyn ProviderAdapter>,
    });
    let ports = Arc::new(FakePorts::default());
    let handle = Runtime::spawn_with_ports(
        storage.clone(),
        registry,
        blobs.clone(),
        RuntimeConfig::default(),
        RuntimePorts {
            git: ports.clone() as Arc<dyn GitWorkspacePort>,
            watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
            quick_action: ports.clone() as Arc<dyn QuickActionRunnerPort>,
            ..RuntimePorts::default()
        },
    )
    .await
    .expect("runtime with rewind-failing provider");
    let pid = project(&storage).await;
    let main_ws = storage
        .list_workspaces(&pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| workspace.kind == WorkspaceKind::Main)
        .expect("main workspace")
        .workspace_id;
    let wt_ws = "ws-worktree".to_owned();
    // A dispatched turn runs in this directory, so the fixture models a live checkout.
    let wt_path = dir.path().join("worktree");
    std::fs::create_dir_all(&wt_path).expect("worktree directory");
    storage
            .execute_write(&format!(
                "INSERT INTO proj_workspaces \
                 (workspace_id, project_id, kind, status, branch_name, worktree_path, \
                  created_at, updated_at, base_branch) VALUES \
                 ('{wt_ws}', '{pid}', 'worktree', 'active', 'braid/demo-12345678', '{}', {}, {}, 'main')",
                wt_path.to_string_lossy(),
                now_ms(),
                now_ms()
            ))
            .await
            .expect("insert worktree workspace");
    let tid = "b2-rewind-thread".to_owned();
    add_thread(&storage, &pid, &wt_ws, &tid).await;
    b2_set_thread_provider(&storage, &tid, "claude").await;
    PortsRig {
        _dir: dir,
        storage,
        blobs,
        handle,
        provider: inner,
        ports,
        pid,
        main_ws,
        wt_ws,
        tid,
    }
}

impl FakePorts {
    fn b2_attach(&self, storage: Storage) {
        *self.b2_storage.lock().unwrap() = Some(storage);
    }
    fn b2_calls(&self) -> B2Calls {
        self.b2.lock().unwrap().clone()
    }
    fn b2_set_skipped(&self, paths: &[&str]) {
        self.b2_behavior.lock().unwrap().skipped =
            paths.iter().map(|path| (*path).to_owned()).collect();
    }
    fn b2_set_restore_outcome(&self, outcome: CheckpointRestoreOutcome) {
        self.b2_behavior.lock().unwrap().restore_outcome = Some(outcome);
    }
    fn b2_set_delete_failure(&self, fail: bool) {
        self.b2_behavior.lock().unwrap().delete_fails = fail;
    }
}

// Test fixture mirrors the persisted checkpoint columns; bundling them would churn many call sites.
#[allow(clippy::too_many_arguments)]
async fn b2_seed_checkpoint(
    storage: &Storage,
    id: &str,
    thread_id: &str,
    turn_id: &str,
    kind: &str,
    created_at: i64,
    skipped: &[&str],
    captured_max: Option<i64>,
) {
    sqlx::query(
        "INSERT INTO checkpoints \
             (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, \
              skipped_files_json, created_at, captured_max_turn_ordinal) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(thread_id)
    .bind(turn_id)
    .bind(kind)
    .bind(format!("refs/braid/checkpoints/{thread_id}/{id}"))
    .bind(format!("sha-{id}"))
    .bind(serde_json::to_string(&skipped).expect("skipped json"))
    .bind(created_at)
    .bind(captured_max)
    .execute(storage.write_pool())
    .await
    .expect("seed checkpoint");
}

async fn b2_link_turn_checkpoint(storage: &Storage, turn_id: &str, checkpoint_id: &str) {
    sqlx::query("UPDATE proj_turns SET checkpoint_id = ? WHERE turn_id = ?")
        .bind(checkpoint_id)
        .bind(turn_id)
        .execute(storage.write_pool())
        .await
        .expect("link turn checkpoint");
}

async fn b2_set_thread_session(storage: &Storage, thread_id: &str, session: Option<&str>) {
    sqlx::query("UPDATE proj_threads SET provider_session_id = ? WHERE thread_id = ?")
        .bind(session)
        .bind(thread_id)
        .execute(storage.write_pool())
        .await
        .expect("set provider session");
}

async fn b2_set_thread_provider(storage: &Storage, thread_id: &str, provider: &str) {
    sqlx::query("UPDATE proj_threads SET provider = ? WHERE thread_id = ?")
        .bind(provider)
        .bind(thread_id)
        .execute(storage.write_pool())
        .await
        .expect("set thread provider");
}

async fn b2_set_turn_provider(storage: &Storage, turn_id: &str, provider: &str) {
    sqlx::query("UPDATE proj_turns SET provider = ? WHERE turn_id = ?")
        .bind(provider)
        .bind(turn_id)
        .execute(storage.write_pool())
        .await
        .expect("set turn provider");
}

async fn b2_seed_gc_effect(storage: &Storage, effect_id: &str, thread_id: &str) {
    sqlx::query(
        "INSERT INTO outbox_effects \
             (effect_id, effect_type, dedupe_key, payload_json, status, locked_until, \
              retry_count, max_retries, created_at, updated_at) \
             VALUES (?, 'gc_checkpoints', NULL, ?, 'pending', NULL, 0, 3, ?, ?)",
    )
    .bind(effect_id)
    .bind(serde_json::to_string(&json!({ "thread_id": thread_id })).expect("gc payload"))
    .bind(now_ms())
    .bind(now_ms())
    .execute(storage.write_pool())
    .await
    .expect("seed gc effect");
}

async fn b2_outbox_rows(storage: &Storage, effect_type: &str) -> Vec<(String, Option<String>)> {
    let rows =
        sqlx::query("SELECT effect_id, dedupe_key FROM outbox_effects WHERE effect_type = ?")
            .bind(effect_type)
            .fetch_all(storage.write_pool())
            .await
            .expect("outbox rows");
    rows.into_iter()
        .map(|row| {
            (
                row.try_get::<String, _>("effect_id").expect("effect id"),
                row.try_get::<Option<String>, _>("dedupe_key")
                    .expect("dedupe key"),
            )
        })
        .collect()
}

async fn b2_drive_outbox(handle: &RuntimeHandle, times: usize) {
    for _ in 0..times {
        handle.run_outbox_once().await.expect("drive outbox");
        tokio::task::yield_now().await;
    }
}

fn b2_restore_command(
    thread_id: &str,
    target_turn_id: &str,
    mode: RestoreMode,
    checkpoint_id: Option<&str>,
    confirm: bool,
) -> Command {
    Command::CheckpointRestore {
        thread_id: thread_id.to_owned(),
        target_turn_id: target_turn_id.to_owned(),
        restore_mode: mode,
        checkpoint_id: checkpoint_id.map(str::to_owned),
        confirm_skipped_files: confirm,
    }
}

// Slice B3: Quick Actions, trust approvals and setup actions through the public command,
// event and persistence boundary. Every runtime reads its trust store from a per-test path.
use braid_core::trust::{TrustStore, canonical_sha256};

use braid_protocol::domain::{
    ActionApprovalOutcome, ActionApprovalRespondResult, QuickActionCommand, QuickActionRunResult,
};

use braid_protocol::rpc::{ThreadSubscribeParams, ThreadSubscribeResult};

static B3_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn b3_ws_id() -> String {
    format!(
        "ws-b3-{}",
        B3_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

#[derive(Clone, Copy, Default)]
enum B3SpawnOutcome {
    #[default]
    Success,
    Quota,
    System,
}

#[derive(Clone, Default)]
struct B3QuickCalls {
    spawned: Vec<QuickActionSpawnRequest>,
    closed: Vec<String>,
}

struct B3QuickPorts {
    calls: Arc<Mutex<B3QuickCalls>>,
    outcome: Arc<Mutex<B3SpawnOutcome>>,
    outcomes: Arc<Mutex<std::collections::HashMap<String, B3SpawnOutcome>>>,
    running: Arc<Mutex<bool>>,
    session: Arc<Mutex<String>>,
}

impl Default for B3QuickPorts {
    fn default() -> Self {
        Self {
            calls: Arc::new(Mutex::new(B3QuickCalls::default())),
            outcome: Arc::new(Mutex::new(B3SpawnOutcome::default())),
            outcomes: Arc::new(Mutex::new(std::collections::HashMap::new())),
            running: Arc::new(Mutex::new(false)),
            session: Arc::new(Mutex::new("pty-b3-1".to_owned())),
        }
    }
}

impl B3QuickPorts {
    fn set_outcome(&self, outcome: B3SpawnOutcome) {
        *self.outcome.lock().unwrap() = outcome;
    }
    fn set_action_outcome(&self, action_id: &str, outcome: B3SpawnOutcome) {
        self.outcomes
            .lock()
            .unwrap()
            .insert(action_id.to_owned(), outcome);
    }
    fn set_running(&self, running: bool) {
        *self.running.lock().unwrap() = running;
    }
    fn calls(&self) -> B3QuickCalls {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl QuickActionRunnerPort for B3QuickPorts {
    async fn spawn_action(&self, request: QuickActionSpawnRequest) -> Result<String, PortError> {
        self.calls.lock().unwrap().spawned.push(request.clone());
        let outcome = self
            .outcomes
            .lock()
            .unwrap()
            .get(&request.action_id)
            .copied()
            .unwrap_or_else(|| *self.outcome.lock().unwrap());
        match outcome {
            B3SpawnOutcome::Success => Ok(self.session.lock().unwrap().clone()),
            B3SpawnOutcome::Quota => Err(PortError::new(ErrorCode::QuotaExceeded, "b3 quota")),
            B3SpawnOutcome::System => Err(PortError::new(ErrorCode::Internal, "b3 spawn failure")),
        }
    }

    async fn close_session(&self, session_id: &str) -> Result<(), PortError> {
        self.calls
            .lock()
            .unwrap()
            .closed
            .push(session_id.to_owned());
        Ok(())
    }

    async fn has_running_pty(&self, _workspace_id: &str) -> Result<bool, PortError> {
        Ok(*self.running.lock().unwrap())
    }

    async fn purge_exited_for_workspace(&self, _workspace_id: &str) -> Result<(), PortError> {
        Ok(())
    }
}

struct B3Rig {
    _dir: tempfile::TempDir,
    storage: Storage,
    handle: RuntimeHandle,
    provider: Arc<MockProvider>,
    ports: Arc<FakePorts>,
    quick: Arc<B3QuickPorts>,
    pid: String,
    main_ws: String,
    wt_ws: String,
    tid: String,
    project_root: PathBuf,
    worktree_root: PathBuf,
    trust_path: PathBuf,
}

impl B3Rig {
    async fn new(trust_path: Option<PathBuf>) -> Self {
        let dir = tempfile::tempdir().expect("b3 temp dir");
        let project_root = dir.path().join("project");
        let worktree_root = dir.path().join("worktree");
        std::fs::create_dir_all(&project_root).expect("project root");
        std::fs::create_dir_all(&worktree_root).expect("worktree root");
        write_b3_config(&project_root, "");
        write_b3_config(&worktree_root, "");
        let trust_path = trust_path.unwrap_or_else(|| dir.path().join("trusted_actions.json"));
        let storage = open_storage(dir.path()).await;
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let provider = Arc::new(MockProvider::new("codex", caps(true, true, true)));
        let registry: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let ports = Arc::new(FakePorts::default());
        let quick = Arc::new(B3QuickPorts::default());
        let runtime_config = RuntimeConfig {
            trust_store_path: trust_path.clone(),
            ..Default::default()
        };
        let handle = Runtime::spawn_with_ports(
            storage.clone(),
            registry,
            blobs,
            runtime_config,
            RuntimePorts {
                git: ports.clone() as Arc<dyn GitWorkspacePort>,
                watcher: ports.clone() as Arc<dyn WorkspaceWatcherPort>,
                quick_action: quick.clone() as Arc<dyn QuickActionRunnerPort>,
                ..RuntimePorts::default()
            },
        )
        .await
        .expect("b3 runtime");
        let project = storage
            .create_project("B3", &project_root.to_string_lossy(), "main")
            .await
            .expect("b3 project");
        let pid = project.project_id;
        let main_ws = storage
            .list_workspaces(&pid)
            .await
            .expect("b3 workspaces")
            .into_iter()
            .find(|workspace| workspace.kind == WorkspaceKind::Main)
            .expect("b3 main workspace")
            .workspace_id;
        let wt_ws = b3_ws_id();
        // A dispatched turn runs in this directory, so the fixture models a live checkout.
        std::fs::create_dir_all(&worktree_root).expect("b3 worktree directory");
        storage
            .execute_write(&format!(
                "INSERT INTO proj_workspaces \
                     (workspace_id, project_id, kind, status, branch_name, worktree_path, \
                      created_at, updated_at, base_branch) VALUES \
                     ('{wt_ws}', '{pid}', 'worktree', 'active', 'braid/b3', '{}', {}, {}, 'main')",
                worktree_root.to_string_lossy(),
                now_ms(),
                now_ms()
            ))
            .await
            .expect("b3 worktree workspace");
        let tid = "b3-thread".to_owned();
        add_thread(&storage, &pid, &wt_ws, &tid).await;
        Self {
            _dir: dir,
            storage,
            handle,
            provider,
            ports,
            quick,
            pid,
            main_ws,
            wt_ws,
            tid,
            project_root,
            worktree_root,
            trust_path,
        }
    }

    async fn submit(&self, id: &str, command: Command) -> CommandResponse {
        self.handle
            .submit(envelope(id, command))
            .await
            .expect("b3 submit")
    }

    fn quick_run(&self, _id: &str, ws: &str, thread: Option<&str>, action: &str) -> Command {
        Command::QuickActionRun {
            project_id: self.pid.clone(),
            workspace_id: ws.to_owned(),
            thread_id: thread.map(str::to_owned),
            action_id: action.to_owned(),
        }
    }

    fn respond(&self, _id: &str, approval_id: &str, outcome: ActionApprovalOutcome) -> Command {
        Command::ActionApprovalRespond {
            approval_id: approval_id.to_owned(),
            outcome,
        }
    }

    async fn approval(&self, id: &str) -> Option<braid_core::storage::ActionApprovalRecord> {
        self.storage
            .get_action_approval(id)
            .await
            .expect("b3 approval lookup")
    }

    fn seed_trust(&self, root: &Path, action: &str, sha: &str) {
        TrustStore::new(&self.trust_path)
            .trust(root, action, sha)
            .expect("b3 seed trust");
    }
}

fn write_b3_config(root: &Path, contents: &str) {
    let dir = root.join(".braid");
    std::fs::create_dir_all(&dir).expect("b3 .braid dir");
    std::fs::write(dir.join("config.toml"), contents).expect("b3 config");
}

fn b3_command(action_id: &str, command: &str, args: &[&str], cwd: &str) -> QuickActionCommand {
    QuickActionCommand {
        action_id: action_id.to_owned(),
        command: command.to_owned(),
        args: args.iter().map(|value| (*value).to_owned()).collect(),
        cwd: cwd.to_owned(),
        ..Default::default()
    }
}

fn b3_toml(section: &str, action: &str, command: &str, args: &[&str], cwd: &str) -> String {
    let args = args
        .iter()
        .map(|value| format!("\"{value}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "[[{section}]]\naction_id = \"{action}\"\ncommand = \"{command}\"\nargs = [{args}]\ncwd = \"{cwd}\"\n"
    )
}

async fn b3_no_event(
    rx: &mut broadcast::Receiver<EventEnvelope>,
    matches: impl Fn(&EventEnvelope) -> bool,
) {
    for _ in 0..20 {
        if let Ok(Ok(envelope)) = tokio::time::timeout(Duration::from_millis(10), rx.recv()).await {
            assert!(!matches(&envelope), "unexpected b3 event: {envelope:?}");
        }
    }
}

fn b3_replay_event(
    replay: &[EventEnvelope],
    matches: impl Fn(&EventEnvelope) -> bool,
) -> EventEnvelope {
    replay
        .iter()
        .find(|envelope| matches(envelope))
        .expect("expected event was not replayed")
        .clone()
}

async fn b3_pending_approval(rig: &B3Rig, ws: &str, action: &str, thread: Option<&str>) -> String {
    let id = format!("b3-run-{}", b3_ws_id());
    let response = rig
        .submit(&id, rig.quick_run(&id, ws, thread, action))
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let result: QuickActionRunResult =
        serde_json::from_value(response.data).expect("b3 run result");
    match result {
        QuickActionRunResult::ApprovalRequired {
            workspace_id,
            approval,
        } => {
            assert_eq!(workspace_id, ws);
            approval.approval_id
        }
        other => panic!("expected approval_required, got {other:?}"),
    }
}

fn b3_thread_create(_id: &str, project_id: &str, mode: Option<WorkspaceMode>) -> Command {
    Command::ThreadCreate(ThreadCreateParams {
        project_id: project_id.to_owned(),
        title: "B3 setup".to_owned(),
        provider: "codex".to_owned(),
        model: "model-a".to_owned(),
        reasoning_effort: None,
        permission_mode: PermissionMode::Supervised,
        interaction_mode: InteractionMode::Normal,
        workspace_mode: mode,
        worktree_base_branch: None,
    })
}

async fn b3_new_worktree_ws(rig: &B3Rig) -> String {
    rig.storage
        .list_workspaces(&rig.pid)
        .await
        .expect("workspaces")
        .into_iter()
        .find(|workspace| {
            workspace.kind == WorkspaceKind::Worktree && workspace.workspace_id != rig.wt_ws
        })
        .expect("newly created worktree workspace")
        .workspace_id
}

async fn setup_card_activities(storage: &Storage, thread_id: &str) -> Vec<Value> {
    committed_payloads(storage, thread_id, "activity")
        .await
        .into_iter()
        .filter(|event| event["activity"]["kind"] == json!("worktree_setup"))
        .collect()
}

mod b1;
mod b2;
mod b3;
mod b4;
mod workspace_reopen;
