use super::*;

/// Outbox effect that derives a thread's title from its first message.
///
/// The thread's own provider is asked for a title with its fast model, bounded by the configured
/// generation timeout. A locked title skips the model entirely, and an unavailable or failing model
/// falls back to the derived first line.
pub(super) struct GenTitleHandler {
    pub(super) handle: tokio::runtime::Handle,
    pub(super) storage: Storage,
    pub(super) providers: Arc<dyn ProviderRegistry>,
    pub(super) requests: mpsc::Sender<RuntimeRequest>,
    pub(super) timeout: Duration,
}

impl EffectHandler for GenTitleHandler {
    fn handle(&self, payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        let thread_id = payload
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "gen_title payload has no thread_id".to_owned())?
            .to_owned();
        let text = payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let storage = self.storage.clone();
        let providers = self.providers.clone();
        let requests = self.requests.clone();
        let timeout = self.timeout;
        // The actor owns the projection write, the committed event and its broadcast, so the
        // handler only asks for the rename and waits for that transaction to finish.
        self.handle.block_on(async move {
            let Some(thread) = storage
                .get_thread(&thread_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(());
            };
            if storage
                .thread_title_locked(&thread_id)
                .await
                .map_err(|error| error.to_string())?
            {
                return Ok(());
            }
            let adapter = providers.get(&thread.provider);
            let (title, _source) =
                handoff::generate_title(adapter.as_deref(), &text, timeout).await;
            let (reply, response) = oneshot::channel();
            requests
                .send(RuntimeRequest::RenameThread {
                    thread_id,
                    title,
                    auto: true,
                    reply,
                })
                .await
                .map_err(|_| "runtime is not accepting thread updates".to_owned())?;
            response
                .await
                .map_err(|_| "runtime stopped before renaming the thread".to_owned())?
                .map_err(|error| error.to_string())
        })
    }
}

/// Outbox effect that captures one completed turn's worktree snapshot.
///
/// The effect resolves the thread's workspace and asks the Git port for a temporary-index snapshot
/// with the host's configured file and untracked budgets. Persistence, the checkpoint event and the
/// skipped-path warning are committed by the serial actor, so this handler only drives Git and then
/// hands the durable write over.
pub(super) struct CreateCheckpointHandler {
    pub(super) handle: tokio::runtime::Handle,
    pub(super) storage: Storage,
    pub(super) ports: Arc<RuntimePorts>,
    pub(super) requests: mpsc::Sender<RuntimeRequest>,
    pub(super) max_file_bytes: u64,
    pub(super) max_untracked: u64,
}

impl EffectHandler for CreateCheckpointHandler {
    fn handle(&self, payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        let thread_id = payload
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "create_checkpoint payload has no thread_id".to_owned())?
            .to_owned();
        let turn_id = payload
            .get("turn_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "create_checkpoint payload has no turn_id".to_owned())?
            .to_owned();
        let checkpoint_id = payload
            .get("checkpoint_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "create_checkpoint payload has no checkpoint_id".to_owned())?
            .to_owned();
        let storage = self.storage.clone();
        let git = self.ports.git.clone();
        let requests = self.requests.clone();
        let max_file_bytes = self.max_file_bytes;
        let max_untracked = self.max_untracked;
        self.handle.block_on(async move {
            let Some(thread) = storage
                .get_thread(&thread_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(());
            };
            let Some(workspace) = storage
                .get_workspace(&thread.workspace_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(());
            };
            if workspace.status != WorkspaceStatus::Active {
                return Ok(());
            }
            let snapshot = match git
                .create_checkpoint(CheckpointRequest {
                    project_id: thread.project_id.clone(),
                    thread_id: thread_id.clone(),
                    checkpoint_id: checkpoint_id.clone(),
                    worktree_path: workspace.worktree_path.into(),
                    kind: CheckpointKind::Turn,
                    max_file_bytes,
                    max_untracked,
                })
                .await
            {
                Ok(snapshot) => snapshot,
                // A host without Git support or a repository that cannot be snapshotted must not
                // fail the turn that already completed; the checkpoint is simply absent.
                Err(error) => {
                    tracing::warn!(
                        %thread_id,
                        %error,
                        "turn checkpoint could not be captured"
                    );
                    return Ok(());
                }
            };
            let (reply, response) = oneshot::channel();
            requests
                .send(RuntimeRequest::PersistCheckpoint {
                    thread_id,
                    turn_id,
                    checkpoint_id,
                    snapshot,
                    reply,
                })
                .await
                .map_err(|_| "runtime is not accepting checkpoint writes".to_owned())?;
            response
                .await
                .map_err(|_| "runtime stopped before persisting the checkpoint".to_owned())?
                .map_err(|error| error.to_string())
        })
    }
}

/// Outbox effect that deletes collectable checkpoint refs and their rows.
///
/// References are removed before the rows so a crash in between leaves an orphan row that the next
/// pass retries, never a reference whose row is already gone.
pub(super) struct GcCheckpointsHandler {
    pub(super) handle: tokio::runtime::Handle,
    pub(super) storage: Storage,
    pub(super) ports: Arc<RuntimePorts>,
    pub(super) max_count: u64,
    pub(super) max_age_days: u64,
}

impl EffectHandler for GcCheckpointsHandler {
    fn handle(&self, payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        let thread_id = payload
            .get("thread_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let storage = self.storage.clone();
        let git = self.ports.git.clone();
        let max_count = self.max_count;
        let max_age_days = self.max_age_days;
        self.handle.block_on(async move {
            let collectable = storage
                .collectable_checkpoints(thread_id.as_deref(), max_count, max_age_days)
                .await
                .map_err(|error| error.to_string())?;
            for checkpoint in collectable {
                let repository_root = storage
                    .get_project(&checkpoint.project_id)
                    .await
                    .map_err(|error| error.to_string())?
                    .map(|project| PathBuf::from(project.root_path))
                    .unwrap_or_default();
                match git
                    .delete_checkpoint(CheckpointDeletion {
                        project_id: checkpoint.project_id,
                        git_ref: checkpoint.git_ref,
                        repository_root,
                    })
                    .await
                {
                    Ok(()) => {
                        storage
                            .delete_checkpoint_row(&checkpoint.checkpoint_id)
                            .await
                            .map_err(|error| error.to_string())?;
                    }
                    Err(error) => {
                        tracing::warn!(
                            checkpoint_id = %checkpoint.checkpoint_id,
                            %error,
                            "checkpoint reference could not be deleted"
                        );
                    }
                }
            }
            Ok(())
        })
    }
}

/// Outbox effect that refreshes one thread's read-only pull request stack.
///
/// The effect resolves the thread's repository from persisted state without opening a write
/// transaction, asks the port for the current stack and hands the records to the serial actor for
/// persistence and publication. A host without a forge client, an unauthenticated client or a
/// non-GitHub remote answers with an empty stack, so a failed sync only logs and never propagates
/// to the turn or merge that scheduled it.
pub(super) struct SyncPullRequestsHandler {
    pub(super) handle: tokio::runtime::Handle,
    pub(super) storage: Storage,
    pub(super) pull_requests: Arc<dyn PullRequestPort>,
    pub(super) requests: mpsc::Sender<RuntimeRequest>,
}

impl EffectHandler for SyncPullRequestsHandler {
    fn handle(&self, payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        let thread_id = payload
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "sync_pr payload has no thread_id".to_owned())?
            .to_owned();
        let storage = self.storage.clone();
        let pull_requests = self.pull_requests.clone();
        let requests = self.requests.clone();
        self.handle.block_on(async move {
            let Some(thread) = storage
                .get_thread(&thread_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(());
            };
            let Some(project) = storage
                .get_project(&thread.project_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(());
            };
            let records = match pull_requests
                .sync(PullRequestSyncRequest {
                    project_id: thread.project_id.clone(),
                    thread_id: thread_id.clone(),
                    repository_root: PathBuf::from(project.root_path),
                })
                .await
            {
                Ok(records) => records,
                Err(error) => {
                    tracing::warn!(%thread_id, %error, "pull request stack could not be read");
                    return Ok(());
                }
            };
            let (reply, response) = oneshot::channel();
            requests
                .send(RuntimeRequest::PersistPullRequests {
                    thread_id,
                    pull_requests: records,
                    reply,
                })
                .await
                .map_err(|_| "runtime is not accepting pull request updates".to_owned())?;
            response
                .await
                .map_err(|_| "runtime stopped before persisting pull requests".to_owned())?
                .map_err(|error| error.to_string())
        })
    }
}
