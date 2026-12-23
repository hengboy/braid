use super::*;

/// Outbox effect that derives a thread's title from its first completed assistant reply.
///
/// A locked or already-titled thread skips the derivation entirely, and the rename may only replace
/// the `New Thread` placeholder, so a native or manual title that lands first always wins.
pub(super) struct GenTitleHandler {
    pub(super) handle: tokio::runtime::Handle,
    pub(super) storage: Storage,
    pub(super) requests: mpsc::Sender<RuntimeRequest>,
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
        let requests = self.requests.clone();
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
            if thread.title != super::NEW_THREAD_TITLE {
                return Ok(());
            }
            let title = handoff::derive_title(&text);
            if title.is_empty() {
                return Ok(());
            }
            let (reply, response) = oneshot::channel();
            requests
                .send(RuntimeRequest::RenameThread {
                    thread_id,
                    title,
                    auto: true,
                    expected_title: Some(super::NEW_THREAD_TITLE.to_owned()),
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

/// Ask the provider's lightweight text path for one readable branch name from a conversation title.
///
/// A provider failure, timeout or unusable answer logs and returns `None`, so branch naming never
/// fails the message or turn that triggered it.
pub(super) async fn generate_branch_name_for_title(
    providers: &Arc<dyn ProviderRegistry>,
    thread_id: &str,
    provider_id: &str,
    model: &str,
    title: &str,
    timeout: Duration,
) -> Option<String> {
    let provider = providers.get(provider_id)?;
    let prompt = branch_name_prompt(title);
    let request = LightweightRequest {
        kind: LightweightKind::BranchName,
        prompt,
        model: Some(model.to_owned()),
        timeout,
    };
    let generated =
        match tokio::time::timeout(timeout, provider.generate_lightweight(request)).await {
            Ok(Ok(text)) => text,
            Ok(Err(error)) => {
                tracing::warn!(
                    %thread_id,
                    %provider_id,
                    %error,
                    "generating a branch name failed"
                );
                return None;
            }
            Err(_) => {
                tracing::warn!(%thread_id, "generating a branch name timed out");
                return None;
            }
        };
    match normalize_branch_name(&generated) {
        Some(branch) => Some(branch),
        None => {
            tracing::warn!(
                %thread_id,
                generated = %generated,
                "model did not return a usable branch name"
            );
            None
        }
    }
}

/// Outbox effect that asks the thread's provider for a readable branch name and hands it to the
/// actor. The placeholder check runs here again so a turn that completed after an earlier rename
/// never triggers a second rename.
pub(super) struct GenBranchNameHandler {
    pub handle: tokio::runtime::Handle,
    pub storage: Storage,
    pub requests: mpsc::Sender<RuntimeRequest>,
    pub providers: Arc<dyn ProviderRegistry>,
    pub timeout: Duration,
}

impl EffectHandler for GenBranchNameHandler {
    fn handle(&self, payload: &Value, _heartbeat: &Heartbeat) -> Result<(), String> {
        let thread_id = payload
            .get("thread_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "gen_branch_name payload has no thread_id".to_owned())?
            .to_owned();
        let storage = self.storage.clone();
        let requests = self.requests.clone();
        let providers = self.providers.clone();
        let timeout = self.timeout;
        self.handle.block_on(async move {
            let Some(thread) = storage
                .get_thread(&thread_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(());
            };
            let title = thread.title.trim();
            if title.is_empty() || title == super::NEW_THREAD_TITLE {
                return Ok(());
            }
            let Some(workspace) = storage
                .get_workspace(&thread.workspace_id)
                .await
                .map_err(|error| error.to_string())?
            else {
                return Ok(());
            };
            if workspace.kind != braid_protocol::domain::WorkspaceKind::Worktree
                || workspace.status != braid_protocol::domain::WorkspaceStatus::Active
                || !is_placeholder_branch_name(&thread_id, &workspace.branch_name)
            {
                return Ok(());
            }
            let Some(proposed_branch) = generate_branch_name_for_title(
                &providers,
                &thread_id,
                &thread.provider,
                &thread.model,
                title,
                timeout,
            )
            .await
            else {
                return Ok(());
            };
            let (reply, response) = oneshot::channel();
            requests
                .send(RuntimeRequest::WorktreeRenameReady {
                    thread_id,
                    proposed_branch,
                    reply,
                })
                .await
                .map_err(|_| "runtime stopped before applying the branch name".to_owned())?;
            response
                .await
                .map_err(|_| "runtime stopped before applying the branch name".to_owned())?
                .map_err(|error| error.to_string())
        })
    }
}
