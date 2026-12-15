//! Serial command runtime that owns every state change of a host.
//!
//! Commands enter through one bounded channel and are applied by a single actor, so a replay of the
//! same `command_id` can never interleave with its original execution. Each command commits its
//! receipt, its events and its projection updates in one SQLite transaction; only after that
//! commit does the actor publish the events, start or steer provider turns and schedule outbox
//! work. Provider events return through the same channel, which keeps persisted transitions and the
//! in-memory supervision of live turns on one ordered path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::domain::{
    ActionApprovalOutcome, ActionApprovalRespondResult, ActionApprovalStatus, Activity,
    ActivityKind, Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest,
    ApprovalStatus, BackgroundTaskKind, BackgroundTaskSource, BackgroundTaskStatus,
    BackgroundTaskSummary, CheckpointKind, CheckpointRecord, CheckpointRestoreResult,
    CheckpointUndoResult, ContextCompactionPayload, MergeConflict, PromoteDispatchOutcome,
    PromoteToSteerResult, QueueReorderResult, QuickActionCommand, QuickActionRunResult,
    QuickActionTrustStatus, RestoreMode, ServerEvent, SubagentCapabilities, SubagentItem,
    SubagentItemKind, SubagentRun, SubagentStatus, Thread, ThreadStatus, ToolCallMetadata,
    ToolCallProgress, ToolCallStatus, TrustWarning, Turn, TurnStatus, UserMessage, Workspace,
    WorkspaceCleanResult, WorkspaceFinishResult, WorkspaceKind, WorkspaceMergeResult,
    WorkspaceMode, WorkspaceReopenResult, WorkspaceStatus, WorktreeSetupAction,
    WorktreeSetupPayload, WorktreeSetupStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{ErrorBody, PullRequestRecord, TextGenerationSource};
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, EventEnvelope, MessageSubmitParams,
    SubagentHistoryResult, ThreadCreateParams, ThreadSubscribeResult,
};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Row, Sqlite, SqlitePool, Transaction};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::ports::{
    AdapterError, CheckpointDeletion, CheckpointRequest, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, NormalizedAgentEvent, PortError, ProviderRegistry,
    PullRequestPort, PullRequestSyncRequest, QuickActionSpawnRequest, SteerInput,
    WorktreeReopenRequest, WorktreeRequest, worktree_lock_reason,
};
use crate::runtime::approval_router::ApprovalRouter;
use crate::runtime::background_tasks::{self, TaskCandidate};
use crate::runtime::dispatch_policy::{self, ActiveTurn, DispatchRequest};
use crate::runtime::event_bus::{EventBus, thread_stream_id};
use crate::runtime::handoff;
use crate::runtime::hooks::{HookEventKind, HookRegistry, RunHookHandler};
use crate::runtime::subagents::{self, SubagentCursor};
use crate::runtime::supervisor::{
    ActiveRunSupervisor, QuestionSubmission, ReconcileReport, question_submission,
};
use crate::runtime::tool_activity::classify;
use crate::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use crate::runtime::{RuntimeConfig, RuntimePorts, RuntimeSink};
use crate::storage::{
    ACTION_APPROVAL_COLUMNS, APPROVAL_COLUMNS, ActionApprovalRecord, AttachmentRecord,
    CHECKPOINT_COLUMNS, Storage, THREAD_COLUMNS, TURN_COLUMNS, WORKSPACE_COLUMNS,
    action_approval_from_row, action_approval_to_wire, approval_from_row, checkpoint_from_row,
    thread_from_row, turn_from_row, workspace_from_row,
};
use crate::trust::{
    canonical_sha256, parse_workspace_config, validate_action_cwd, workspace_config_path,
};

mod agents;
mod effects;
mod support;
use effects::*;
use support::*;

mod approvals;
mod fork;
mod messages;
mod projects;
mod quick_actions;
mod subscriptions;
mod threads;
mod workspaces;

/// Lease held by the runtime's own outbox worker.
const OUTBOX_LEASE: Duration = Duration::from_secs(30);
/// Placeholder every thread carries until a provider reports or generates a title.
const NEW_THREAD_TITLE: &str = "New Thread";
/// Retry budget of a title generation.
const TITLE_RETRIES: u32 = 3;
/// Retry budget of one pull request stack refresh.
const PR_SYNC_RETRIES: u32 = 3;
/// Completed turns of prior context a portable handoff carries.
const HANDOFF_CONTEXT_TURNS: u32 = 6;

/// Entry point that assembles a host runtime.
pub struct Runtime;

impl Runtime {
    /// Build the event bus, approval router, supervisor, outbox worker and serial actor.
    ///
    /// The supervisor is constructed with a sink that feeds the actor channel, so provider events
    /// are applied by the same serial loop that handles commands instead of mutating state from an
    /// adapter task.
    pub async fn spawn(
        storage: Storage,
        providers: Arc<dyn ProviderRegistry>,
        blobs: BlobStore,
        config: RuntimeConfig,
    ) -> Result<RuntimeHandle, CoreError> {
        Self::spawn_with_ports(storage, providers, blobs, config, RuntimePorts::default()).await
    }

    /// Build a runtime around caller-supplied workspace, watcher and terminal ports.
    ///
    /// A host that owns real Git and terminal engines injects them here; [`Runtime::spawn`] keeps
    /// the same lifecycle with ports that report unavailability for Git operations.
    pub async fn spawn_with_ports(
        storage: Storage,
        providers: Arc<dyn ProviderRegistry>,
        blobs: BlobStore,
        config: RuntimeConfig,
        ports: RuntimePorts,
    ) -> Result<RuntimeHandle, CoreError> {
        // Startup reconciliation: an approval that a previous process persisted can never be
        // resumed, so it is cancelled before the actor accepts its first command.
        storage.cancel_all_pending_action_approvals().await?;
        let bus = Arc::new(EventBus::with_capacity(config.event_bus_capacity));
        let router = ApprovalRouter::new();
        let (tx, rx) = mpsc::channel::<RuntimeRequest>(config.command_capacity.max(1));
        let sink: Arc<dyn RuntimeSink> = Arc::new(ChannelSink { tx: tx.clone() });
        let supervisor = ActiveRunSupervisor::new(
            storage.clone(),
            providers.clone(),
            blobs.clone(),
            bus.clone(),
            router.clone(),
            sink,
            config.hot_buffer_limits,
        );

        let outbox = OutboxWorker::new(storage.clone(), OUTBOX_LEASE);
        outbox.register(
            "gen_title",
            Arc::new(GenTitleHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                requests: tx.clone(),
            }),
        );
        let ports = Arc::new(ports);
        // A checkout created before Braid locked its worktrees, or one an operator unlocked by
        // hand, is restored here before any turn runs. Best effort: a directory that already
        // vanished is skipped and a Git error is logged, because one broken workspace must not
        // keep the host from serving every other conversation.
        relock_active_worktrees(&storage, ports.git.as_ref()).await;
        outbox.register(
            "create_checkpoint",
            Arc::new(CreateCheckpointHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                ports: ports.clone(),
                requests: tx.clone(),
                max_file_bytes: config.checkpoint_max_file_bytes,
                max_untracked: config.checkpoint_max_untracked,
            }),
        );
        outbox.register(
            "gc_checkpoints",
            Arc::new(GcCheckpointsHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                ports: ports.clone(),
                max_count: config.checkpoint_max_count,
                max_age_days: config.checkpoint_max_age_days,
            }),
        );
        outbox.register(
            "sync_pr",
            Arc::new(SyncPullRequestsHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                pull_requests: ports.pull_request.clone(),
                requests: tx.clone(),
            }),
        );

        // External hooks run on their own outbox worker. The main worker only claims its own
        // effect types, so a hook that sits at its timeout cannot delay a checkpoint or PR refresh.
        let hooks = HookRegistry::new(
            config.hooks.clone(),
            config.host_id.clone(),
            config.data_dir.clone(),
        );
        let hook_outbox = OutboxWorker::new(storage.clone(), OUTBOX_LEASE);
        hook_outbox.register(
            "run_hook",
            Arc::new(RunHookHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                hooks: hooks.clone(),
            }),
        );

        // Adapter-owned background loops release completed provider subprocesses once their idle
        // budget elapses, so a finished session does not keep a child alive for the host lifetime.
        providers.start_maintenance();

        let actor = Actor {
            storage: storage.clone(),
            providers,
            bus: bus.clone(),
            router: router.clone(),
            supervisor: supervisor.clone(),
            outbox: outbox.clone(),
            hook_outbox: hook_outbox.clone(),
            hooks: hooks.clone(),
            blobs,
            ports,
            trust: crate::trust::TrustStore::new(config.trust_store_path.clone()),
            checkpoint_max_file_bytes: config.checkpoint_max_file_bytes,
            checkpoint_max_untracked: config.checkpoint_max_untracked,
            lightweight_generation_timeout: config.lightweight_generation_timeout,
            resume_semaphore: Arc::new(tokio::sync::Semaphore::new(
                config.resume_max_concurrency.max(1),
            )),
            resume_budget: config.resume_budget,
            resume_tasks: std::sync::Mutex::new(Vec::new()),
            background_task_updates: std::sync::Mutex::new(HashMap::new()),
        };
        tokio::spawn(async move { actor.run(rx).await });

        let (stop, stop_rx) = tokio::sync::watch::channel(false);
        let background = Arc::new(BackgroundTasks {
            stop,
            handles: std::sync::Mutex::new(Vec::new()),
        });
        background.push(tokio::spawn(run_outbox_loop(
            outbox.clone(),
            config.outbox_poll_interval,
            stop_rx.clone(),
        )));
        background.push(tokio::spawn(run_outbox_loop(
            hook_outbox.clone(),
            config.outbox_poll_interval,
            stop_rx.clone(),
        )));
        background.push(tokio::spawn(run_maintenance_loop(
            storage.clone(),
            outbox.clone(),
            config.maintenance_interval,
            stop_rx,
        )));

        Ok(RuntimeHandle {
            tx,
            bus,
            storage,
            router,
            supervisor,
            outbox,
            hook_outbox,
            hooks,
            background,
        })
    }
}

/// Periodic runtime work that shutdown must stop before it returns.
struct BackgroundTasks {
    stop: tokio::sync::watch::Sender<bool>,
    handles: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl BackgroundTasks {
    fn push(&self, handle: tokio::task::JoinHandle<()>) {
        self.handles
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(handle);
    }

    /// Signal both loops and wait for each to finish.
    ///
    /// Shutdown calls this only after the actor has replied, so a loop that is finishing an effect
    /// can still reach the actor instead of racing its stop.
    async fn stop(&self) {
        let _ = self.stop.send(true);
        let handles = std::mem::take(
            &mut *self
                .handles
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        );
        for handle in handles {
            let _ = handle.await;
        }
    }
}

/// Poll the outbox on a fixed cadence until the runtime stops.
///
/// An empty poll is the steady state, so only a failed pass is reported.
async fn run_outbox_loop(
    outbox: OutboxWorker,
    interval: Duration,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(interval.max(Duration::from_millis(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = stop.changed() => break,
        }
        if *stop.borrow() {
            break;
        }
        if let Err(error) = outbox.run_once(crate::now_ms()).await {
            tracing::warn!(%error, "background outbox pass failed");
        }
    }
}

/// Run the storage maintenance pass on a fixed cadence until the runtime stops.
///
/// Each pass also schedules checkpoint collection; the outbox deduplicates the pending effect so a
/// slow collection cannot accumulate behind the maintenance timer.
async fn run_maintenance_loop(
    storage: Storage,
    outbox: OutboxWorker,
    interval: Duration,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut ticker = tokio::time::interval(interval.max(Duration::from_millis(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = stop.changed() => break,
        }
        if *stop.borrow() {
            break;
        }
        if let Err(error) = storage.maintenance().await {
            tracing::warn!(%error, "background storage maintenance failed");
        }
        if let Err(error) = outbox
            .enqueue("gc_checkpoints", Some("periodic"), json!({}), 3)
            .await
        {
            tracing::warn!(%error, "periodic checkpoint collection could not be scheduled");
        }
    }
}

/// Cloneable surface a host server uses to talk to its one runtime.
#[derive(Clone)]
pub struct RuntimeHandle {
    tx: mpsc::Sender<RuntimeRequest>,
    bus: Arc<EventBus>,
    storage: Storage,
    router: Arc<ApprovalRouter>,
    supervisor: Arc<ActiveRunSupervisor>,
    outbox: OutboxWorker,
    hook_outbox: OutboxWorker,
    hooks: Arc<HookRegistry>,
    background: Arc<BackgroundTasks>,
}

impl RuntimeHandle {
    /// Apply one command through the serial actor and wait for its receipt.
    pub async fn submit(&self, envelope: CommandEnvelope) -> Result<CommandResponse, CoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::Command { envelope, reply })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting commands".to_owned()))?;
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Live stream of committed and transient events.
    pub fn events(&self) -> broadcast::Receiver<EventEnvelope> {
        self.bus.subscribe_raw()
    }

    /// Attach a receiver and snapshot a thread without missing or duplicating a frame.
    pub async fn subscribe_thread(
        &self,
        thread_id: &str,
        last_seq: i64,
    ) -> Result<ThreadSubscribeResult, CoreError> {
        let thread = self
            .storage
            .get_thread(thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let subscription = self
            .bus
            .open_subscription(&self.storage, thread_id, last_seq)
            .await?;
        let turns = self.storage.list_turns(thread_id).await?;
        let queued_turns = self.storage.list_queued_turns(thread_id).await?;
        let mut action_approvals = Vec::new();
        for record in self
            .storage
            .list_pending_action_approvals(&thread.workspace_id)
            .await?
        {
            action_approvals.push(crate::storage::action_approval_to_wire(&record)?);
        }
        let attachments = self
            .storage
            .list_attachments(thread_id)
            .await?
            .iter()
            .map(|record| crate::storage::attachment_to_wire(record, thread_id))
            .collect();
        let subagents = self.storage.list_subagent_summaries(thread_id).await?;
        let activities = self.storage.list_thread_activities(thread_id).await?;
        let background_tasks = self
            .storage
            .list_background_tasks_by_thread(thread_id)
            .await?;
        let replay_truncated = subscription.replay_truncated;
        let mut approvals = subscription.approvals;
        for approval in self.storage.list_pending_approvals(thread_id).await? {
            if !approvals
                .iter()
                .any(|known| known.approval_id == approval.approval_id)
            {
                approvals.push(approval);
            }
        }
        Ok(ThreadSubscribeResult {
            thread,
            turns,
            queued_turns,
            approvals,
            committed_seq: subscription.committed_seq,
            hot: subscription.hot,
            action_approvals,
            attachments,
            subagents,
            activities,
            background_tasks,
            replay_truncated,
        })
    }

    /// Claim and run at most one outbox effect, returning the type that was processed.
    pub async fn run_outbox_once(&self) -> Result<Option<String>, CoreError> {
        let Some(effect_id) = self.outbox.run_once(crate::now_ms()).await? else {
            return Ok(None);
        };
        self.storage.outbox_effect_type(&effect_id).await
    }

    /// Claim and run at most one external hook, returning the hook effect's id.
    pub async fn run_hook_once(&self) -> Result<Option<String>, CoreError> {
        self.hook_outbox.run_once(crate::now_ms()).await
    }

    /// Report an observed session checkout commit to the host's session hooks.
    ///
    /// A checkout commit is observed by the workspace bridge, outside the actor, so this never
    /// propagates an enqueue failure: a hook is an observer and must not fail the commit.
    pub async fn notify_checkout_committed(
        &self,
        workspace_id: &str,
        thread_id: Option<&str>,
        branch: &str,
        head: &str,
        subject: Option<&str>,
    ) {
        let data = json!({
            "workspace_id": workspace_id,
            "branch": branch,
            "head": head,
            "subject": subject,
        });
        if let Err(error) = self
            .hooks
            .enqueue_detached_kind(
                &self.hook_outbox,
                HookEventKind::ChangesCommitted,
                thread_id,
                data,
                crate::now_ms(),
            )
            .await
        {
            tracing::warn!(
                %error,
                workspace_id,
                branch,
                "changes.committed hook could not be enqueued"
            );
        }
    }

    /// Report an observed session checkout push to the host's session hooks.
    ///
    /// Like [`Self::notify_checkout_committed`] this never propagates an enqueue failure.
    pub async fn notify_checkout_pushed(
        &self,
        workspace_id: &str,
        thread_id: Option<&str>,
        branch: &str,
        head: &str,
    ) {
        let data = json!({
            "workspace_id": workspace_id,
            "branch": branch,
            "head": head,
        });
        if let Err(error) = self
            .hooks
            .enqueue_detached_kind(
                &self.hook_outbox,
                HookEventKind::ChangesPushed,
                thread_id,
                data,
                crate::now_ms(),
            )
            .await
        {
            tracing::warn!(
                %error,
                workspace_id,
                branch,
                "changes.pushed hook could not be enqueued"
            );
        }
    }

    /// Stop the actor, cancel every supervised provider turn and join the background loops.
    ///
    /// The actor replies before the loops are signalled, so an in-flight effect can still finish
    /// its actor request; the call returns only after every loop has stopped.
    pub async fn shutdown(&self) {
        let (reply, stopped) = oneshot::channel();
        if self
            .tx
            .send(RuntimeRequest::Shutdown { reply })
            .await
            .is_ok()
        {
            let _ = stopped.await;
        }
        self.supervisor.shutdown().await;
        self.background.stop().await;
    }

    /// Shared event bus of this runtime.
    pub fn bus(&self) -> Arc<EventBus> {
        self.bus.clone()
    }

    /// Shared approval router that holds the waiters of live turns.
    pub fn approval_router(&self) -> Arc<ApprovalRouter> {
        self.router.clone()
    }

    /// Reconcile turns that survived a crash, cleaned up removed checkouts, then restart the ones
    /// that can resume.
    ///
    /// Both host entry points run this before they bind their listener, so a client never observes
    /// a turn that no process is running any more. A checkout removed outside Braid is terminal for
    /// its workspace and is reconciled between the two passes, so the resume pass can never dispatch
    /// into a workspace that has no directory left.
    pub async fn reconcile_and_resume(&self) -> Result<ReconcileReport, CoreError> {
        let report = ActiveRunSupervisor::reconcile_startup(&self.storage, &self.bus).await?;
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::ReconcileRemovedWorkspaces { reply })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting commands".to_owned()))?;
        let reconciled = response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))??;
        tracing::info!(
            workspaces = reconciled,
            "reconciled workspaces whose checkout was removed"
        );
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::ResumeInterruptedTurns { reply })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting commands".to_owned()))?;
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))??;
        Ok(report)
    }
}

/// Restore the lock on every managed checkout the host still owns.
///
/// The lock is what stops an external `git worktree remove` from deleting a directory a turn is
/// running in, so a host upgrading from a build without it must not leave the checkouts it already
/// has unprotected. A workspace whose directory is gone is skipped: there is nothing left to lock,
/// and the actor reconciles it into `cleaned` before any turn resumes.
async fn relock_active_worktrees(storage: &Storage, git: &dyn GitWorkspacePort) {
    let workspaces = match storage.list_active_worktree_workspaces().await {
        Ok(workspaces) => workspaces,
        Err(error) => {
            tracing::warn!(%error, "listing the workspaces to re-lock failed");
            return;
        }
    };
    for workspace in workspaces {
        let path = PathBuf::from(&workspace.worktree_path);
        if !path.is_dir() {
            continue;
        }
        if let Err(error) = git
            .ensure_worktree_locked(
                &workspace.project_id,
                &path,
                &worktree_lock_reason(&workspace.workspace_id),
            )
            .await
        {
            tracing::warn!(
                %error,
                workspace_id = %workspace.workspace_id,
                "re-locking a managed worktree failed"
            );
        }
    }
}

/// One unit of work serialised by the actor.
///
/// The actor consumes each request immediately, so boxing the largest payload would add an
/// allocation and a dereference on every request without avoiding a retained allocation.
#[allow(clippy::large_enum_variant)]
enum RuntimeRequest {
    /// A client command and the channel its receipt is sent on.
    Command {
        envelope: CommandEnvelope,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// A normalised provider event for one turn.
    Agent {
        turn_id: String,
        event: NormalizedAgentEvent,
    },
    /// Rewrite a thread's title and publish the committed update.
    RenameThread {
        thread_id: String,
        title: String,
        /// Automatic renames honour a locked title; an explicit rename always applies.
        auto: bool,
        /// When set, an automatic rename applies only while the thread still has this title.
        expected_title: Option<String>,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Persist one captured turn checkpoint, link its turn and publish the result.
    PersistCheckpoint {
        thread_id: String,
        turn_id: String,
        checkpoint_id: String,
        snapshot: CheckpointSnapshot,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Replace one thread's pull request stack projection and publish the update.
    PersistPullRequests {
        thread_id: String,
        pull_requests: Vec<PullRequestRecord>,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Restart the newest interrupted turn of every eligible thread.
    ResumeInterruptedTurns {
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Mark every active worktree whose checkout was removed outside Braid as cleaned.
    ReconcileRemovedWorkspaces {
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Stop the actor after the current request.
    Shutdown { reply: oneshot::Sender<()> },
}

/// Bridge from the supervisor's forwarding tasks into the actor channel.
struct ChannelSink {
    tx: mpsc::Sender<RuntimeRequest>,
}

#[async_trait]
impl RuntimeSink for ChannelSink {
    async fn agent_event(&self, turn_id: String, event: NormalizedAgentEvent) {
        let _ = self.tx.send(RuntimeRequest::Agent { turn_id, event }).await;
    }
}

/// An asynchronous follow-up that runs only after the command transaction commits.
enum Action {
    Dispatch {
        thread: Box<Thread>,
        turn: Box<Turn>,
        cwd: PathBuf,
        /// Portable handoff summary prefixed to the provider context only.
        handoff: Option<String>,
        /// Whether this dispatch continues a turn a host restart already started.
        host_restart_continuation: bool,
    },
    Steer {
        turn_id: String,
        input: SteerInput,
    },
    Cancel {
        turn_id: String,
    },
    ResolveApproval {
        request_id: String,
        kind: ApprovalKind,
        decision: ApprovalDecision,
    },
    /// Terminate a provider session that the committed command replaced.
    CloseProviderSession {
        provider: String,
        session_id: String,
    },
    /// Stop watching a workspace whose checkout the committed command released.
    UnwatchWorkspace {
        workspace_id: String,
    },
    /// Start or restore watching a workspace whose checkout the committed command reopened.
    WatchWorkspace {
        workspace_id: String,
        path: PathBuf,
    },
    /// Drop the exited terminal replay buffers of a released workspace.
    PurgeExitedSessions {
        workspace_id: String,
    },
}

/// A workspace-scoped event published after its command committed.
///
/// Workspace lifecycle changes are addressed to every thread of the workspace rather than to one
/// thread stream, so they carry the workspace they belong to instead of a persisted event row.
struct WorkspaceNotice {
    workspace_id: String,
    event: ServerEvent,
}

/// Everything one transaction produced for a command.
struct Outcome {
    thread_id: String,
    events: Vec<(&'static str, ServerEvent)>,
    /// Workspace-scoped frames to publish once the transaction commits.
    notices: Vec<WorkspaceNotice>,
    data: Value,
    actions: Vec<Action>,
    status: CommandStatus,
    error: Option<ErrorBody>,
    /// In-memory state to release only after the command transaction commits.
    terminal_cleanup: Option<TerminalCleanup>,
}

/// Live state a committed terminal turn no longer owns.
///
/// A terminal transition cancels the approvals it was waiting on and releases its hot buffer, but
/// those in-memory changes must follow the durable commit: a rollback would otherwise leave a turn
/// that is still persisted as active without a waiter and without buffered output.
struct TerminalCleanup {
    thread_id: String,
    cancelled_approvals: Vec<Approval>,
}

impl Outcome {
    fn accepted(thread_id: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            events: Vec::new(),
            notices: Vec::new(),
            data: Value::Null,
            actions: Vec::new(),
            status: CommandStatus::Accepted,
            error: None,
            terminal_cleanup: None,
        }
    }

    /// A command rejected as invalid without touching any state.
    fn rejected(thread_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            thread_id: thread_id.into(),
            events: Vec::new(),
            notices: Vec::new(),
            data: json!({}),
            actions: Vec::new(),
            status: CommandStatus::Rejected,
            error: Some(ErrorBody {
                code: ErrorCode::InvalidRequest,
                message: message.into(),
                detail: None,
            }),
            terminal_cleanup: None,
        }
    }

    /// A command rejected with the wire code that describes why.
    fn rejected_with(
        thread_id: impl Into<String>,
        code: ErrorCode,
        message: impl Into<String>,
    ) -> Self {
        let mut outcome = Self::rejected(thread_id, message);
        if let Some(error) = outcome.error.as_mut() {
            error.code = code;
        }
        outcome
    }
}

/// A handoff summary generated before a cross-provider message commits.
struct PreparedHandoff {
    previous_provider: String,
    next_provider: String,
    summary: String,
    source: TextGenerationSource,
}

/// The terminal evidence an adapter attached to one tool result.
struct ToolCompletion {
    status: ToolCallStatus,
    output_preview: Option<String>,
    exit_code: Option<i32>,
    metadata: Option<ToolCallMetadata>,
}

/// The one loop that applies commands and provider events in arrival order.
struct Actor {
    storage: Storage,
    providers: Arc<dyn ProviderRegistry>,
    bus: Arc<EventBus>,
    router: Arc<ApprovalRouter>,
    supervisor: Arc<ActiveRunSupervisor>,
    outbox: OutboxWorker,
    hook_outbox: OutboxWorker,
    hooks: Arc<HookRegistry>,
    blobs: BlobStore,
    ports: Arc<RuntimePorts>,
    trust: crate::trust::TrustStore,
    checkpoint_max_file_bytes: u64,
    checkpoint_max_untracked: u64,
    lightweight_generation_timeout: Duration,
    /// Bounds how many startup-resumed dispatches reach their provider at once.
    resume_semaphore: Arc<tokio::sync::Semaphore>,
    /// Largest number of interrupted turns one startup pass resumes.
    resume_budget: usize,
    /// Background dispatches of startup-resumed turns, drained before shutdown replies.
    resume_tasks: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// Last persisted stream update of each background task, keyed by task id.
    background_task_updates: std::sync::Mutex<HashMap<String, i64>>,
}

impl Actor {
    async fn run(self, mut requests: mpsc::Receiver<RuntimeRequest>) {
        while let Some(request) = requests.recv().await {
            match request {
                RuntimeRequest::Command { envelope, reply } => {
                    let result = self.handle_command(envelope).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::Agent { turn_id, event } => {
                    if let Err(error) = self.handle_agent(turn_id, event).await {
                        tracing::warn!(%error, "agent event was not applied");
                    }
                }
                RuntimeRequest::RenameThread {
                    thread_id,
                    title,
                    auto,
                    expected_title,
                    reply,
                } => {
                    let result = self
                        .rename_thread(thread_id, title, auto, expected_title)
                        .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::PersistCheckpoint {
                    thread_id,
                    turn_id,
                    checkpoint_id,
                    snapshot,
                    reply,
                } => {
                    let result = self
                        .persist_checkpoint(thread_id, turn_id, checkpoint_id, snapshot)
                        .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::PersistPullRequests {
                    thread_id,
                    pull_requests,
                    reply,
                } => {
                    let result = self.persist_pull_requests(thread_id, pull_requests).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::ResumeInterruptedTurns { reply } => {
                    let result = self.resume_interrupted_turns().await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::ReconcileRemovedWorkspaces { reply } => {
                    let result = self.reconcile_removed_workspaces().await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::Shutdown { reply } => {
                    // A spawned resume dispatch may still be inside `adapter.start_turn`. Draining
                    // its task before replying means the supervisor has recorded the run (or the
                    // task already returned) before `RuntimeHandle::shutdown` cancels supervised
                    // turns, so a resumed provider process can never register after the drain.
                    let tasks = std::mem::take(
                        &mut *self
                            .resume_tasks
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()),
                    );
                    for task in tasks {
                        let _ = task.await;
                    }
                    let _ = reply.send(());
                    break;
                }
            }
        }
    }

    async fn handle_command(
        &self,
        envelope: CommandEnvelope,
    ) -> Result<CommandResponse, CoreError> {
        let command_id = envelope.command_id.clone();
        // A subscription is a transport concern rather than a state change, so it is served
        // directly and never records a receipt: the same client connection re-subscribing twice
        // must observe each thread's own snapshot.
        if let Command::ThreadSubscribe(params) = &envelope.command {
            let result = self
                .subscribe_thread_result(&params.thread_id, params.last_seq)
                .await?;
            return Ok(CommandResponse {
                command_id,
                status: CommandStatus::Accepted,
                data: serde_json::to_value(result)?,
                error: None,
            });
        }
        // A subagent history read returns its own result document and reports an unknown run as the
        // canonical `not_found` error instead of the transport's generic internal failure.
        if let Command::SubagentHistory {
            thread_id,
            subagent_id,
            after_sequence,
        } = &envelope.command
        {
            return match self
                .subagent_history_result(thread_id, subagent_id, *after_sequence)
                .await
            {
                Ok(result) => Ok(CommandResponse {
                    command_id,
                    status: CommandStatus::Accepted,
                    data: serde_json::to_value(result)?,
                    error: None,
                }),
                Err(CoreError::NotFound) => Ok(CommandResponse {
                    command_id,
                    status: CommandStatus::Rejected,
                    data: Value::Null,
                    error: Some(ErrorBody {
                        code: ErrorCode::NotFound,
                        message: format!("subagent run `{subagent_id}` not found"),
                        detail: None,
                    }),
                }),
                Err(error) => Err(error),
            };
        }
        if let Some(data) = self.storage.command_receipt(&command_id).await? {
            return Ok(CommandResponse {
                command_id,
                status: CommandStatus::AlreadyAccepted,
                data,
                error: None,
            });
        }

        let now = crate::now_ms();
        // Child controls are live transport actions: the persisted run decides whether the command
        // is actionable and the bound adapter decides whether it may reach the provider at all.
        let control = match &envelope.command {
            Command::SubagentSteer {
                thread_id,
                subagent_id,
                text,
            } => Some((
                thread_id.clone(),
                subagent_id.clone(),
                self.subagent_steer_result(thread_id, subagent_id, text)
                    .await,
            )),
            Command::SubagentCancel {
                thread_id,
                subagent_id,
            } => Some((
                thread_id.clone(),
                subagent_id.clone(),
                self.subagent_cancel_result(thread_id, subagent_id).await,
            )),
            _ => None,
        };
        if let Some((thread_id, subagent_id, result)) = control {
            let outcome = match result {
                Ok(run) => {
                    let mut outcome = Outcome::accepted(thread_id);
                    outcome.data = serde_json::to_value(run)?;
                    outcome
                }
                Err(CoreError::NotFound) => Outcome::rejected_with(
                    thread_id,
                    ErrorCode::NotFound,
                    format!("subagent run `{subagent_id}` not found"),
                ),
                Err(CoreError::InvalidState(message)) => {
                    Outcome::rejected_with(thread_id, ErrorCode::InvalidState, message)
                }
                Err(error) => return Err(error),
            };
            let receipt = serde_json::to_string(&outcome.data)?;
            let transaction = self.storage.write_pool().begin().await?;
            self.finalize(
                transaction,
                &outcome.thread_id,
                &[],
                Some((&command_id, &receipt)),
                now,
            )
            .await?;
            return Ok(CommandResponse {
                command_id,
                status: outcome.status,
                data: outcome.data,
                error: outcome.error,
            });
        }
        // A fork needs its provider session forked before the copy transaction opens, so a slow
        // provider call never holds the single writer; the transaction re-checks every guard before
        // it writes any row.
        if let Command::ThreadFork { thread_id } = &envelope.command {
            return self.execute_thread_fork(&command_id, thread_id, now).await;
        }
        // A cross-provider handoff is generated before the write transaction opens: the fast model
        // reads persisted state only, and a slow model must never hold the single writer open.
        let prepared_handoff = match &envelope.command {
            Command::MessageSubmit(params) => self.prepare_handoff(params).await?,
            _ => None,
        };
        // Deleting a thread releases its provider session before the row disappears, and the close
        // happens outside the write transaction so a slow provider shutdown never holds the writer.
        if let Command::ThreadDelete { thread_id } = &envelope.command {
            self.close_thread_session_for_delete(thread_id).await;
        }
        // Deleting a project closes every project thread's provider session before its rows are
        // removed. The same read-only pre-checks the transaction repeats guard this side effect, so
        // a rejected delete never tears down a session it would have kept.
        if let Command::ProjectDelete { project_id } = &envelope.command {
            self.close_project_sessions_for_delete(project_id).await;
        }
        let mut transaction = self.storage.write_pool().begin().await?;
        let mut responded_approval: Option<String> = None;
        let mut outcome = match envelope.command {
            Command::ThreadCreate(params) => {
                self.plan_thread_create(&mut transaction, params, now)
                    .await?
            }
            Command::ThreadIsolate { thread_id } => {
                self.plan_thread_isolate(&mut transaction, &thread_id, now)
                    .await?
            }
            Command::MessageSubmit(params) => {
                self.plan_message_submit(&mut transaction, params, now, prepared_handoff)
                    .await?
            }
            Command::TurnCancel {
                thread_id,
                turn_id,
                hold_queue,
            } => {
                self.plan_turn_cancel(&mut transaction, &thread_id, &turn_id, hold_queue, now)
                    .await?
            }
            Command::QueuedTurnCancel { thread_id, turn_id } => {
                self.plan_queued_turn_cancel(&mut transaction, &thread_id, &turn_id, now)
                    .await?
            }
            Command::QueueResume { thread_id } => {
                self.plan_queue_resume(&mut transaction, &thread_id, now)
                    .await?
            }
            Command::ApprovalRespond {
                thread_id,
                approval_id,
                decision,
                client_id,
            } => {
                let resolved = self
                    .plan_approval_respond(
                        &mut transaction,
                        &thread_id,
                        &approval_id,
                        decision,
                        client_id,
                        now,
                    )
                    .await?;
                if resolved.status == CommandStatus::Accepted {
                    responded_approval = Some(approval_id);
                }
                resolved
            }
            // These commands are answered by an earlier branch or by the transport that owns the
            // connection.
            Command::SessionHello(_)
            | Command::ThreadSubscribe(_)
            | Command::SubagentHistory { .. }
            | Command::ThreadFork { .. }
            | Command::SubagentSteer { .. }
            | Command::SubagentCancel { .. }
            | Command::GlobalSubscribe
            | Command::SessionPing
            | Command::Unknown => not_handled_by_runtime(),
            Command::ThreadRename { thread_id, title } => {
                self.plan_thread_rename(&mut transaction, &thread_id, title, now)
                    .await?
            }
            Command::ThreadArchive { thread_id } => {
                self.plan_thread_archive(&mut transaction, &thread_id, now)
                    .await?
            }
            Command::ThreadUnarchive { thread_id } => {
                self.plan_thread_unarchive(&mut transaction, &thread_id, now)
                    .await?
            }
            Command::ThreadPin { thread_id } => {
                self.plan_thread_pin(&mut transaction, &thread_id, now)
                    .await?
            }
            Command::ThreadUnpin { thread_id } => {
                self.plan_thread_unpin(&mut transaction, &thread_id, now)
                    .await?
            }
            Command::ThreadDelete { thread_id } => {
                self.plan_thread_delete(&mut transaction, &thread_id)
                    .await?
            }
            Command::ProjectDelete { project_id } => {
                self.plan_project_delete(&mut transaction, &project_id, now)
                    .await?
            }
            Command::QueuedTurnEdit {
                thread_id,
                turn_id,
                message,
            } => {
                self.plan_queued_turn_edit(&mut transaction, &thread_id, &turn_id, message, now)
                    .await?
            }
            Command::QueuedTurnReorder {
                thread_id,
                ordered_turn_ids,
            } => {
                self.plan_queued_turn_reorder(&mut transaction, &thread_id, ordered_turn_ids, now)
                    .await?
            }
            Command::QueuedTurnPromoteToSteer { thread_id, turn_id } => {
                self.plan_queued_turn_promote(&mut transaction, &thread_id, &turn_id, now)
                    .await?
            }
            Command::WorkspaceMerge {
                project_id,
                workspace_id,
                merge_target_branch,
            } => {
                self.plan_workspace_merge(
                    &mut transaction,
                    &project_id,
                    &workspace_id,
                    merge_target_branch,
                    now,
                )
                .await?
            }
            Command::WorkspaceClean {
                project_id,
                workspace_id,
                force,
            } => {
                self.plan_workspace_clean(&mut transaction, &project_id, &workspace_id, force, now)
                    .await?
            }
            Command::WorkspaceFinish {
                project_id,
                workspace_id,
            } => {
                self.plan_workspace_finish(&mut transaction, &project_id, &workspace_id, now)
                    .await?
            }
            Command::WorkspaceReopen {
                project_id,
                workspace_id,
            } => {
                self.plan_workspace_reopen(&mut transaction, &project_id, &workspace_id, now)
                    .await?
            }
            Command::WorkspaceDismissMergeConflict {
                project_id,
                workspace_id,
            } => {
                self.plan_workspace_dismiss_merge_conflict(
                    &mut transaction,
                    &project_id,
                    &workspace_id,
                    now,
                )
                .await?
            }
            Command::CheckpointRestore {
                thread_id,
                target_turn_id,
                restore_mode,
                checkpoint_id,
                confirm_skipped_files,
            } => {
                self.plan_checkpoint_restore(
                    &mut transaction,
                    &thread_id,
                    &target_turn_id,
                    restore_mode,
                    checkpoint_id,
                    confirm_skipped_files,
                    now,
                )
                .await?
            }
            Command::QuickActionRun {
                project_id,
                workspace_id,
                thread_id,
                action_id,
            } => {
                self.plan_quick_action_run(
                    &mut transaction,
                    &project_id,
                    &workspace_id,
                    thread_id.as_deref(),
                    &action_id,
                )
                .await?
            }
            Command::CheckpointUndoRestore { thread_id } => {
                self.plan_checkpoint_undo(&mut transaction, &thread_id, now)
                    .await?
            }
            Command::ActionApprovalRespond {
                approval_id,
                outcome,
            } => {
                self.plan_action_approval_respond(&mut transaction, &approval_id, outcome, now)
                    .await?
            }
        };

        let receipt = serde_json::to_string(&outcome.data)?;
        self.finalize(
            transaction,
            &outcome.thread_id,
            &outcome.events,
            Some((&command_id, &receipt)),
            now,
        )
        .await?;
        if let Some(cleanup) = outcome.terminal_cleanup.take() {
            self.release_terminal_state(cleanup);
        }
        if let Some(approval_id) = responded_approval {
            self.bus
                .remove_pending_approvals(&outcome.thread_id, &[approval_id]);
        }
        let notices = std::mem::take(&mut outcome.notices);
        self.publish_notices(notices).await;
        let actions = std::mem::take(&mut outcome.actions);
        self.execute(actions).await;

        Ok(CommandResponse {
            command_id,
            status: outcome.status,
            data: outcome.data,
            error: outcome.error,
        })
    }

    /// Enqueue external hooks and built-in lifecycle effects for one committed event.
    ///
    /// Both calls run inside the command transaction, so an event and the work it schedules are
    /// committed together. External hooks use the dedicated hook outbox; built-in effects keep
    /// their original outbox types and dedupe keys.
    async fn enqueue_hooks_for_event(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        seq: i64,
        event: &ServerEvent,
        now: i64,
    ) -> Result<(), CoreError> {
        self.hooks
            .enqueue_in_tx(transaction, &self.hook_outbox, thread_id, seq, event, now)
            .await?;
        self.enqueue_builtin_effects(transaction, event, now).await
    }

    async fn enqueue_builtin_effects(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        event: &ServerEvent,
        _now: i64,
    ) -> Result<(), CoreError> {
        // A completed turn captures one checkpoint and refreshes the pull-request stack unless the
        // thread belongs to the hidden No Project space. The first completed turn also supplies the
        // text for a locally derived title at zero token cost.
        let ServerEvent::TurnCompleted { turn } = event else {
            return Ok(());
        };
        if turn.ordinal == 1 {
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "gen_title",
                    Some(&turn.thread_id),
                    json!({
                        "thread_id": turn.thread_id.clone(),
                        "text": turn.assistant_message.clone().unwrap_or_default(),
                    }),
                    TITLE_RETRIES,
                )
                .await?;
        }
        let hidden_project: i64 = sqlx::query_scalar(
            "SELECT p.hidden FROM proj_threads t \
             JOIN proj_projects p ON p.project_id = t.project_id WHERE t.thread_id = ?",
        )
        .bind(&turn.thread_id)
        .fetch_optional(&mut **transaction)
        .await?
        .unwrap_or(0);
        if hidden_project == 0 {
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "create_checkpoint",
                    Some(&turn.turn_id),
                    json!({
                        "thread_id": turn.thread_id.clone(),
                        "turn_id": turn.turn_id.clone(),
                        "checkpoint_id": uuid::Uuid::now_v7().to_string(),
                    }),
                    3,
                )
                .await?;
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "sync_pr",
                    Some(&format!("thread:{}", turn.thread_id)),
                    json!({ "thread_id": turn.thread_id.clone() }),
                    PR_SYNC_RETRIES,
                )
                .await?;
        }
        Ok(())
    }

    /// Insert events, advance the thread watermark, store the receipt and publish after commit.
    async fn finalize(
        &self,
        mut transaction: Transaction<'_, Sqlite>,
        thread_id: &str,
        events: &[(&'static str, ServerEvent)],
        receipt: Option<(&str, &str)>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut envelopes = Vec::with_capacity(events.len());
        for (event_type, event) in events {
            // A child run's completion carries the files that run wrote. The items are read inside
            // the same transaction and keyed by `subagent_id`, so the persisted event replays with
            // the same projection a later snapshot computes.
            let event = match event {
                ServerEvent::SubagentCompleted { thread_id, run } => {
                    let mut run = run.clone();
                    run.changed_files = crate::subagent_files::changed_files_in_tx(
                        &mut transaction,
                        &self.blobs,
                        &run.subagent_id,
                    )
                    .await?;
                    ServerEvent::SubagentCompleted {
                        thread_id: thread_id.clone(),
                        run,
                    }
                }
                other => other.clone(),
            };
            let seq = append_event(&mut transaction, thread_id, event_type, &event, now).await?;
            self.enqueue_hooks_for_event(&mut transaction, thread_id, seq, &event, now)
                .await?;
            envelopes.push(EventEnvelope {
                seq,
                stream_id: thread_stream_id(thread_id),
                event,
            });
        }
        if let Some(envelope) = envelopes.last() {
            sqlx::query(
                "UPDATE proj_threads SET last_event_seq = ?, updated_at = ? WHERE thread_id = ?",
            )
            .bind(envelope.seq)
            .bind(now)
            .bind(thread_id)
            .execute(&mut *transaction)
            .await?;
        }
        if let Some((command_id, result_json)) = receipt {
            sqlx::query(
                "INSERT INTO command_receipts (command_id, accepted_at, result_json) \
                 VALUES (?, ?, ?)",
            )
            .bind(command_id)
            .bind(now)
            .bind(result_json)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;

        for envelope in envelopes {
            self.bus.set_committed_seq(thread_id, envelope.seq);
            self.bus.broadcast(envelope);
        }
        Ok(())
    }

    /// Publish committed workspace-scoped changes to the threads that live in each workspace.
    ///
    /// The read happens after the command transaction committed, so a subscriber can only be told
    /// about a workspace state that is already durable.
    async fn publish_notices(&self, notices: Vec<WorkspaceNotice>) {
        for notice in notices {
            let thread_ids: Vec<String> = match sqlx::query_scalar(
                "SELECT thread_id FROM proj_threads WHERE workspace_id = ? ORDER BY updated_at",
            )
            .bind(&notice.workspace_id)
            .fetch_all(self.storage.read_pool())
            .await
            {
                Ok(thread_ids) => thread_ids,
                Err(error) => {
                    tracing::warn!(
                        workspace_id = %notice.workspace_id,
                        %error,
                        "workspace-scoped event could not resolve its subscribers"
                    );
                    Vec::new()
                }
            };
            if let Err(error) = self
                .hooks
                .enqueue_detached(&self.hook_outbox, &notice.event, crate::now_ms())
                .await
            {
                tracing::warn!(
                    workspace_id = %notice.workspace_id,
                    %error,
                    "workspace-scoped hook could not be enqueued"
                );
            }
            self.bus
                .publish_workspace_event(&notice.workspace_id, &thread_ids, notice.event);
        }
    }

    /// Persist one captured turn checkpoint, link its turn and publish the committed result.
    ///
    /// The turn is claimed only while it is still a completed baseline, so a checkpoint captured
    /// before a rollback cannot re-link a turn the operator already collapsed. Skipped paths stay a
    /// warning activity: they never fail the turn that produced the snapshot.
    async fn persist_checkpoint(
        &self,
        thread_id: String,
        turn_id: String,
        checkpoint_id: String,
        snapshot: CheckpointSnapshot,
    ) -> Result<(), CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.write_pool().begin().await?;
        let claim = sqlx::query(
            "UPDATE proj_turns SET checkpoint_id = ? \
             WHERE turn_id = ? AND status = 'completed' AND rolled_back_at IS NULL",
        )
        .bind(&checkpoint_id)
        .bind(&turn_id)
        .execute(&mut *transaction)
        .await?;
        if claim.rows_affected() == 0 {
            return Ok(());
        }
        sqlx::query(
            "INSERT INTO checkpoints \
             (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, skipped_files_json, \
              created_at) VALUES (?, ?, ?, 'turn', ?, ?, ?, ?)",
        )
        .bind(&checkpoint_id)
        .bind(&thread_id)
        .bind(&turn_id)
        .bind(&snapshot.git_ref)
        .bind(&snapshot.commit_sha)
        .bind(serde_json::to_string(&snapshot.skipped_files)?)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        self.outbox
            .enqueue_in_tx(
                &mut transaction,
                "gc_checkpoints",
                Some(&format!("thread:{thread_id}")),
                json!({ "thread_id": thread_id }),
                3,
            )
            .await?;

        let record = CheckpointRecord {
            checkpoint_id,
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            kind: CheckpointKind::Turn,
            created_at: now,
            skipped_files: snapshot.skipped_files.clone(),
        };
        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "checkpoint_created",
            ServerEvent::CheckpointCreated { checkpoint: record },
        )];
        if !snapshot.skipped_files.is_empty() {
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: Activity {
                        activity_id: uuid::Uuid::now_v7().to_string(),
                        thread_id: thread_id.clone(),
                        turn_id: Some(turn_id),
                        kind: ActivityKind::CheckpointSkippedFilesWarning,
                        summary: format!(
                            "checkpoint skipped {} path(s) beyond the snapshot budget",
                            snapshot.skipped_files.len()
                        ),
                        payload: json!({ "skipped_files": snapshot.skipped_files }),
                        created_at: now,
                    },
                },
            ));
        }
        self.finalize(transaction, &thread_id, &events, None, now)
            .await
    }

    /// Replace a thread's pull request stack and publish the committed update.
    ///
    /// The whole stack is rewritten so a pull request that was merged, closed or dropped from the
    /// forge disappears from the projection instead of lingering with a stale state. An empty
    /// stack is a valid answer and clears the thread's rows.
    async fn persist_pull_requests(
        &self,
        thread_id: String,
        pull_requests: Vec<PullRequestRecord>,
    ) -> Result<(), CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.write_pool().begin().await?;
        if load_thread(&mut transaction, &thread_id).await?.is_none() {
            return Ok(());
        }
        sqlx::query("DELETE FROM proj_pull_requests WHERE thread_id = ?")
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
        for record in &pull_requests {
            sqlx::query(
                "INSERT INTO proj_pull_requests \
                 (pr_id, thread_id, number, url, state, base_branch, head_branch, stack_order, \
                  synced_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(format!("{thread_id}:{}", record.number))
            .bind(&thread_id)
            .bind(record.number)
            .bind(&record.url)
            .bind(record.state.as_str())
            .bind(&record.base_branch)
            .bind(&record.head_branch)
            .bind(record.stack_order)
            .bind(now)
            .execute(&mut *transaction)
            .await?;
        }
        let events = vec![(
            "pull_requests_updated",
            ServerEvent::PullRequestsUpdated {
                thread_id: thread_id.clone(),
                pull_requests,
            },
        )];
        self.finalize(transaction, &thread_id, &events, None, now)
            .await
    }

    /// Restart the newest interrupted turn of every eligible thread.
    ///
    /// Each turn is reset and announced in its own committed transaction, then dispatched in a
    /// background task so a slow provider start never delays host bind or the serial command path.
    /// The plan and its commit stay serial, and only the provider dispatch is throttled: the first
    /// `resume_budget` candidates are restarted and a turn beyond the budget keeps `interrupted`.
    async fn resume_interrupted_turns(&self) -> Result<usize, CoreError> {
        let candidates = self.storage.list_latest_interrupted_turns().await?;
        let offered = candidates.len();
        let candidates: Vec<(String, String)> =
            candidates.into_iter().take(self.resume_budget).collect();
        if candidates.len() < offered {
            tracing::info!(
                skipped = offered - candidates.len(),
                budget = self.resume_budget,
                "startup resume budget left interrupted turns for manual recovery"
            );
        }
        let mut resumed = 0usize;
        for (thread_id, turn_id) in candidates {
            let now = crate::now_ms();
            let mut transaction = self.storage.write_pool().begin().await?;
            let planned =
                match plan_resume_interrupted_turn(&mut transaction, &thread_id, &turn_id, now)
                    .await
                {
                    Ok(planned) => planned,
                    Err(error) => {
                        tracing::warn!(
                            %thread_id,
                            %turn_id,
                            %error,
                            "planning a restart resume failed"
                        );
                        transaction.rollback().await?;
                        continue;
                    }
                };
            let Some(mut outcome) = planned else {
                transaction.rollback().await?;
                continue;
            };
            let events = std::mem::take(&mut outcome.events);
            let actions = std::mem::take(&mut outcome.actions);
            self.finalize(transaction, &thread_id, &events, None, now)
                .await?;
            for action in actions {
                let Action::Dispatch {
                    thread,
                    turn,
                    cwd,
                    handoff,
                    host_restart_continuation,
                } = action
                else {
                    continue;
                };
                debug_assert!(handoff.is_none());
                let supervisor = self.supervisor.clone();
                let semaphore = self.resume_semaphore.clone();
                let handle = tokio::spawn(async move {
                    // The permit lives for the whole dispatch and is released when this task ends.
                    let Ok(_permit) = semaphore.acquire_owned().await else {
                        return;
                    };
                    if let Err(error) = supervisor
                        .dispatch(&thread, &turn, cwd, host_restart_continuation)
                        .await
                    {
                        tracing::warn!(
                            turn_id = %turn.turn_id,
                            %error,
                            "resumed turn dispatch failed"
                        );
                    }
                });
                let mut tasks = self
                    .resume_tasks
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                tasks.push(handle);
                drop(tasks);
                resumed += 1;
            }
        }
        Ok(resumed)
    }

    async fn execute(&self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Dispatch {
                    thread,
                    turn,
                    cwd,
                    handoff: summary,
                    host_restart_continuation,
                } => {
                    // The persisted turn keeps the operator's message; only the provider context
                    // carries the handoff, so a later read of the turn never shows injected text.
                    let mut dispatch_turn = turn;
                    if let Some(summary) = summary {
                        dispatch_turn.user_message.text =
                            format!("{summary}\n\n{}", dispatch_turn.user_message.text);
                    }
                    if let Err(error) = self
                        .supervisor
                        .dispatch(&thread, &dispatch_turn, cwd, host_restart_continuation)
                        .await
                    {
                        tracing::warn!(turn_id = %dispatch_turn.turn_id, %error, "turn dispatch failed");
                    }
                }
                Action::Steer { turn_id, input } => {
                    if let Err(error) = self.supervisor.steer(&turn_id, input).await {
                        tracing::warn!(%turn_id, %error, "steering a turn failed");
                    }
                }
                Action::Cancel { turn_id } => {
                    if let Err(error) = self.supervisor.cancel(&turn_id).await {
                        tracing::warn!(%turn_id, %error, "cancelling a turn failed");
                    }
                }
                Action::ResolveApproval {
                    request_id,
                    kind,
                    decision,
                } => {
                    // The turn's forwarder answers the provider through the call that matches the
                    // approval kind once this durable resolution wakes it.
                    if !self.router.resolve(&request_id, decision) {
                        tracing::debug!(
                            %request_id,
                            kind = kind.as_str(),
                            "resolved approval no longer had a waiting turn"
                        );
                    }
                }
                Action::CloseProviderSession {
                    provider,
                    session_id,
                } => {
                    // Closing a replaced session is best-effort: the command that replaced it has
                    // already committed, so a failure must not turn into a command failure.
                    match self.providers.get(&provider) {
                        Some(adapter) => {
                            if let Err(error) = adapter.close_session(&session_id).await {
                                tracing::warn!(
                                    %provider,
                                    %session_id,
                                    %error,
                                    "closing the replaced provider session failed"
                                );
                            }
                        }
                        None => tracing::warn!(
                            %provider,
                            %session_id,
                            "no adapter registered to close the replaced provider session"
                        ),
                    }
                }
                Action::UnwatchWorkspace { workspace_id } => {
                    if let Err(error) = self.ports.watcher.unwatch(&workspace_id).await {
                        tracing::warn!(%workspace_id, %error, "stopping a workspace watcher failed");
                    }
                }
                Action::WatchWorkspace { workspace_id, path } => {
                    if let Err(error) = self.ports.watcher.watch(&workspace_id, &path).await {
                        tracing::warn!(
                            %workspace_id,
                            path = %path.display(),
                            %error,
                            "restarting a workspace watcher failed"
                        );
                    }
                }
                Action::PurgeExitedSessions { workspace_id } => {
                    if let Err(error) = self
                        .ports
                        .quick_action
                        .purge_exited_for_workspace(&workspace_id)
                        .await
                    {
                        tracing::warn!(
                            %workspace_id,
                            %error,
                            "purging exited terminal replay buffers failed"
                        );
                    }
                }
            }
        }
    }
}
