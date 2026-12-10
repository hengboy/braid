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
    ApprovalStatus, CheckpointKind, CheckpointRecord, CheckpointRestoreResult,
    CheckpointUndoResult, ContextCompactionPayload, PromoteDispatchOutcome, PromoteToSteerResult,
    QueueReorderResult, QuickActionCommand, QuickActionRunResult, QuickActionTrustStatus,
    RestoreMode, ServerEvent, SubagentCapabilities, SubagentItem, SubagentItemKind, SubagentRun,
    SubagentStatus, Thread, ThreadStatus, ToolCallMetadata, ToolCallProgress, ToolCallStatus,
    TrustWarning, Turn, TurnStatus, UserMessage, Workspace, WorkspaceCleanResult, WorkspaceKind,
    WorkspaceMergeResult, WorkspaceMode, WorkspaceStatus, WorktreeSetupAction,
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
    CheckpointSnapshot, NormalizedAgentEvent, ProviderRegistry, PullRequestPort,
    PullRequestSyncRequest, QuickActionSpawnRequest, SteerInput, WorktreeRequest,
};
use crate::runtime::approval_router::ApprovalRouter;
use crate::runtime::dispatch_policy::{self, ActiveTurn, DispatchRequest};
use crate::runtime::event_bus::{EventBus, thread_stream_id};
use crate::runtime::handoff;
use crate::runtime::hooks::{HookRegistry, RunHookHandler};
use crate::runtime::subagents::{self, SubagentCursor};
use crate::runtime::supervisor::{ActiveRunSupervisor, QuestionSubmission, question_submission};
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

/// Lease held by the runtime's own outbox worker.
const OUTBOX_LEASE: Duration = Duration::from_secs(30);
/// Retry budget of a title derivation.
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
                providers: providers.clone(),
                requests: tx.clone(),
                timeout: config.lightweight_generation_timeout,
            }),
        );
        let ports = Arc::new(ports);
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
            hooks,
            blobs,
            ports,
            trust: crate::trust::TrustStore::new(config.trust_store_path.clone()),
            checkpoint_max_file_bytes: config.checkpoint_max_file_bytes,
            checkpoint_max_untracked: config.checkpoint_max_untracked,
            lightweight_generation_timeout: config.lightweight_generation_timeout,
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
                    reply,
                } => {
                    let result = self.rename_thread(thread_id, title, auto).await;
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
                RuntimeRequest::Shutdown { reply } => {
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
            Command::ThreadSnooze {
                thread_id,
                snoozed_until,
            } => {
                self.plan_thread_snooze(&mut transaction, &thread_id, snoozed_until, now)
                    .await?
            }
            Command::ThreadWake { thread_id } => {
                self.plan_thread_wake(&mut transaction, &thread_id, now)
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

    /// Fork one idle shared-main conversation into a new thread.
    ///
    /// Every refusal is decided before the copy transaction writes a row, and the provider session
    /// fork happens outside the transaction. The commit then writes the new thread, its copied
    /// completed turns and attachment references, the source divider and the target creation event
    /// together; both streams are published only after that commit.
    async fn execute_thread_fork(
        &self,
        command_id: &str,
        thread_id: &str,
        now: i64,
    ) -> Result<CommandResponse, CoreError> {
        let Some(source) = self.storage.get_thread(thread_id).await? else {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist and cannot be forked"),
            ));
        };
        if let Some(response) = self.fork_preconditions(&source).await? {
            return Ok(fork_refusal(command_id, response.0, response.1));
        }
        let Some(adapter) = self.providers.get(&source.provider) else {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::Unsupported,
                format!(
                    "provider `{}` is not available here, so this conversation cannot be forked",
                    source.provider
                ),
            ));
        };
        if !adapter.capabilities().supports_session_fork {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::Unsupported,
                format!(
                    "provider `{}` does not support forking this conversation",
                    source.provider
                ),
            ));
        }
        let forked_session = match source.provider_session_id.as_deref() {
            Some(session) => match adapter.fork_session(session).await {
                Ok(forked) => Some(forked),
                Err(AdapterError::Unsupported(message)) => {
                    return Ok(fork_refusal(
                        command_id,
                        ErrorCode::Unsupported,
                        format!(
                            "provider `{}` cannot fork this session: {message}",
                            source.provider
                        ),
                    ));
                }
                Err(error) => {
                    return Ok(fork_refusal(
                        command_id,
                        ErrorCode::InvalidState,
                        format!("the provider session could not be forked: {error}"),
                    ));
                }
            },
            None => None,
        };

        let mut transaction = self.storage.write_pool().begin().await?;
        // Re-check the guards under the writer so a source that started moving after the read is
        // still refused without writing any row.
        let Some(current) = load_thread(&mut transaction, thread_id).await? else {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist and cannot be forked"),
            ));
        };
        let Some(current_workspace) =
            load_workspace(&mut transaction, &current.workspace_id).await?
        else {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "the source workspace no longer exists, so this conversation cannot be forked"
                    .to_owned(),
            ));
        };
        if current.status != ThreadStatus::Idle || current_workspace.kind != WorkspaceKind::Main {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "forks require an idle thread on a shared main workspace".to_owned(),
            ));
        }
        let locked_active: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
             AND status IN ('queued', 'preparing', 'running', 'waiting_approval')",
        )
        .bind(thread_id)
        .fetch_one(&mut *transaction)
        .await?;
        if locked_active > 0 {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "a thread with a queued, running or approval-waiting turn cannot be forked"
                    .to_owned(),
            ));
        }
        let turn_sql = format!(
            "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? AND status = 'completed' \
             ORDER BY ordinal, turn_id"
        );
        let rows = sqlx::query(AssertSqlSafe(turn_sql))
            .bind(thread_id)
            .fetch_all(&mut *transaction)
            .await?;
        let completed: Vec<Turn> = rows
            .iter()
            .map(turn_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        if completed.is_empty() {
            return Ok(fork_refusal(
                command_id,
                ErrorCode::InvalidState,
                "a thread needs at least one completed turn before it can be forked".to_owned(),
            ));
        }

        let target = Thread {
            thread_id: uuid::Uuid::now_v7().to_string(),
            project_id: current.project_id.clone(),
            workspace_id: current.workspace_id.clone(),
            title: format!("{} (fork)", current.title),
            status: ThreadStatus::Idle,
            provider: current.provider.clone(),
            provider_session_id: forked_session,
            model: current.model.clone(),
            reasoning_effort: current.reasoning_effort.clone(),
            permission_mode: current.permission_mode,
            interaction_mode: current.interaction_mode,
            queue_held: false,
            last_event_seq: 0,
            updated_at: now,
            archived_at: None,
            pinned_at: None,
            snoozed_until: None,
            forked_from_thread_id: Some(current.thread_id.clone()),
        };
        insert_thread(&mut transaction, &target).await?;
        // Every attachment the copied turns reference keeps its source row untouched; the fork
        // instead gets its own row per distinct source id, sharing only the content-addressed blob.
        // Repeated ids across turns therefore resolve to the same copied row.
        let mut copied_attachments: HashMap<String, String> = HashMap::new();
        for turn in &completed {
            for attachment_id in &turn.user_message.attachments {
                if copied_attachments.contains_key(attachment_id) {
                    continue;
                }
                let Some(record) = self.storage.get_attachment(attachment_id).await? else {
                    continue;
                };
                if record.thread_id.as_deref() != Some(thread_id) {
                    continue;
                }
                let copied_id =
                    copy_fork_attachment(&mut transaction, &target.thread_id, &record).await?;
                copied_attachments.insert(attachment_id.clone(), copied_id);
            }
        }
        for (index, turn) in completed.iter().enumerate() {
            let mut copied_turn = turn.clone();
            for attachment_id in &mut copied_turn.user_message.attachments {
                if let Some(copied_id) = copied_attachments.get(attachment_id) {
                    *attachment_id = copied_id.clone();
                }
            }
            insert_forked_turn(
                &mut transaction,
                &target.thread_id,
                index as i64 + 1,
                &copied_turn,
            )
            .await?;
        }

        let source_activity = Activity {
            activity_id: uuid::Uuid::now_v7().to_string(),
            thread_id: thread_id.to_owned(),
            turn_id: None,
            kind: ActivityKind::Fork,
            summary: format!("Conversation forked to {}", target.title),
            payload: json!({ "target_thread_id": target.thread_id }),
            created_at: now,
        };
        let source_event = ServerEvent::Activity {
            activity: source_activity,
        };
        let target_event = ServerEvent::ThreadCreated {
            thread: target.clone(),
        };
        let source_seq =
            append_event(&mut transaction, thread_id, "activity", &source_event, now).await?;
        sqlx::query(
            "UPDATE proj_threads SET last_event_seq = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(source_seq)
        .bind(now)
        .bind(thread_id)
        .execute(&mut *transaction)
        .await?;
        let target_seq = append_event(
            &mut transaction,
            &target.thread_id,
            "thread_created",
            &target_event,
            now,
        )
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET last_event_seq = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(target_seq)
        .bind(now)
        .bind(&target.thread_id)
        .execute(&mut *transaction)
        .await?;

        let data = serde_json::to_value(&target)?;
        sqlx::query(
            "INSERT INTO command_receipts (command_id, accepted_at, result_json) \
             VALUES (?, ?, ?)",
        )
        .bind(command_id)
        .bind(now)
        .bind(serde_json::to_string(&data)?)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;

        for (stream_thread, seq, event) in [
            (thread_id.to_owned(), source_seq, source_event),
            (target.thread_id.clone(), target_seq, target_event),
        ] {
            let envelope = EventEnvelope {
                seq,
                stream_id: thread_stream_id(&stream_thread),
                event,
            };
            self.bus.set_committed_seq(&stream_thread, seq);
            self.bus.broadcast(envelope);
        }
        Ok(CommandResponse {
            command_id: command_id.to_owned(),
            status: CommandStatus::Accepted,
            data,
            error: None,
        })
    }

    /// Read-only fork eligibility that must hold before the provider is asked to fork a session.
    async fn fork_preconditions(
        &self,
        source: &Thread,
    ) -> Result<Option<(ErrorCode, String)>, CoreError> {
        let Some(workspace) = self.storage.get_workspace(&source.workspace_id).await? else {
            return Ok(Some((
                ErrorCode::InvalidState,
                "the source workspace no longer exists, so this conversation cannot be forked"
                    .to_owned(),
            )));
        };
        if workspace.kind != WorkspaceKind::Main {
            return Ok(Some((
                ErrorCode::InvalidState,
                "forks require a shared main workspace; an isolated worktree cannot be forked"
                    .to_owned(),
            )));
        }
        if source.status != ThreadStatus::Idle {
            return Ok(Some((
                ErrorCode::InvalidState,
                "forks require an idle thread; finish or cancel the active turn first".to_owned(),
            )));
        }
        let turns = self.storage.list_turns(&source.thread_id).await?;
        if turns.iter().any(|turn| {
            matches!(
                turn.status,
                TurnStatus::Queued
                    | TurnStatus::Preparing
                    | TurnStatus::Running
                    | TurnStatus::WaitingApproval
            )
        }) {
            return Ok(Some((
                ErrorCode::InvalidState,
                "a thread with a queued, running or approval-waiting turn cannot be forked"
                    .to_owned(),
            )));
        }
        if !turns
            .iter()
            .any(|turn| turn.status == TurnStatus::Completed)
        {
            return Ok(Some((
                ErrorCode::InvalidState,
                "a thread needs at least one completed turn before it can be forked".to_owned(),
            )));
        }
        Ok(None)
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
        match event {
            // The first turn is the only one that derives a title, exactly as the old direct call
            // did on the message-submit path.
            ServerEvent::TurnStarted { turn } if turn.ordinal == 1 => {
                // A promoted first turn after a restart must not derive a second title when the
                // first delivery already ran. Any row with this dedupe key counts as delivered.
                let already: Option<String> = sqlx::query_scalar(
                    "SELECT effect_id FROM outbox_effects \
                     WHERE effect_type = 'gen_title' AND dedupe_key = ? LIMIT 1",
                )
                .bind(&turn.thread_id)
                .fetch_optional(&mut **transaction)
                .await?;
                if already.is_none() {
                    self.outbox
                        .enqueue_in_tx(
                            transaction,
                            "gen_title",
                            Some(&turn.thread_id),
                            json!({
                                "thread_id": turn.thread_id.clone(),
                                "text": turn.user_message.text.clone(),
                            }),
                            TITLE_RETRIES,
                        )
                        .await?;
                }
            }
            // A completed turn captures one checkpoint and refreshes the pull-request stack unless
            // the thread belongs to the hidden No Project space.
            ServerEvent::TurnCompleted { turn } => {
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
            }
            _ => {}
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
            let seq = append_event(&mut transaction, thread_id, event_type, event, now).await?;
            self.enqueue_hooks_for_event(&mut transaction, thread_id, seq, event, now)
                .await?;
            envelopes.push(EventEnvelope {
                seq,
                stream_id: thread_stream_id(thread_id),
                event: event.clone(),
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

    /// Snapshot a thread the way a subscription must observe it.
    ///
    /// The receiver attaches before the watermark, hot state and pending approvals are read, and the
    /// pending Quick Action approvals are narrowed to the thread's own workspace so a subscriber can
    /// never act on another checkout's request.
    async fn subscribe_thread_result(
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
            action_approvals.push(action_approval_to_wire(&record)?);
        }
        let attachments = self
            .storage
            .list_attachments(thread_id)
            .await?
            .iter()
            .map(|record| crate::storage::attachment_to_wire(record, thread_id))
            .collect();
        let subagents = self.storage.list_subagent_summaries(thread_id).await?;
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
        })
    }

    /// Read one run and the items a client is missing, keyed by the run's monotonic cursor.
    async fn subagent_history_result(
        &self,
        thread_id: &str,
        subagent_id: &str,
        after_sequence: Option<i64>,
    ) -> Result<SubagentHistoryResult, CoreError> {
        let run = self
            .storage
            .get_subagent(subagent_id)
            .await?
            .filter(|run| run.thread_id == thread_id)
            .ok_or(CoreError::NotFound)?;
        let items = self
            .storage
            .list_subagent_items(subagent_id, after_sequence)
            .await?;
        Ok(SubagentHistoryResult { run, items })
    }

    /// Load a run that a child control may act on: it must belong to the thread, still be running
    /// and have a live parent turn this host supervises.
    async fn live_subagent_run(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<(SubagentRun, String), CoreError> {
        let run = self
            .storage
            .get_subagent(subagent_id)
            .await?
            .filter(|run| run.thread_id == thread_id)
            .ok_or(CoreError::NotFound)?;
        let turn_id = run
            .parent_turn_id
            .clone()
            .filter(|turn_id| self.supervisor.is_active(turn_id));
        match turn_id {
            Some(turn_id) if !subagents::run_is_terminal(run.status) => Ok((run, turn_id)),
            _ => Err(CoreError::InvalidState(format!(
                "subagent run `{subagent_id}` is no longer actionable"
            ))),
        }
    }

    /// Forward one steer prompt and answer with the run's current projection.
    async fn subagent_steer_result(
        &self,
        thread_id: &str,
        subagent_id: &str,
        text: &str,
    ) -> Result<SubagentRun, CoreError> {
        let (run, turn_id) = self.live_subagent_run(thread_id, subagent_id).await?;
        if !run.capabilities.steer {
            return Err(CoreError::InvalidState(format!(
                "subagent steer is unsupported for run `{subagent_id}`"
            )));
        }
        self.supervisor
            .steer_subagent(&turn_id, subagent_id, text)
            .await?;
        self.storage
            .get_subagent(subagent_id)
            .await?
            .ok_or(CoreError::NotFound)
    }

    /// Cancel one child run and answer with its current projection.
    async fn subagent_cancel_result(
        &self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<SubagentRun, CoreError> {
        let (run, turn_id) = self.live_subagent_run(thread_id, subagent_id).await?;
        if !run.capabilities.cancel {
            return Err(CoreError::InvalidState(format!(
                "subagent cancel is unsupported for run `{subagent_id}`"
            )));
        }
        self.supervisor
            .cancel_subagent(&turn_id, subagent_id)
            .await?;
        self.storage
            .get_subagent(subagent_id)
            .await?
            .ok_or(CoreError::NotFound)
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

    /// Generate the portable handoff for a cross-provider message before its transaction opens.
    ///
    /// Generation reads only committed state, so a slow fast-model call happens outside the single
    /// writer. A thread that never completed a turn has nothing to summarise and is skipped
    /// entirely, and an unavailable or failing provider is summarised locally.
    async fn prepare_handoff(
        &self,
        params: &MessageSubmitParams,
    ) -> Result<Option<PreparedHandoff>, CoreError> {
        let Some(thread) = self.storage.get_thread(&params.thread_id).await? else {
            return Ok(None);
        };
        let next_provider = params
            .provider
            .clone()
            .unwrap_or_else(|| thread.provider.clone());
        if next_provider == thread.provider {
            return Ok(None);
        }
        if self
            .storage
            .count_completed_turns(&thread.thread_id)
            .await?
            == 0
        {
            return Ok(None);
        }
        let turns = self
            .storage
            .list_completed_turns(&thread.thread_id, HANDOFF_CONTEXT_TURNS)
            .await?;
        let adapter = self.providers.get(&next_provider);
        let (summary, source) = handoff::generate_handoff(
            adapter.as_deref(),
            &thread.provider,
            &next_provider,
            &turns,
            self.lightweight_generation_timeout,
        )
        .await;
        Ok(Some(PreparedHandoff {
            previous_provider: thread.provider,
            next_provider,
            summary,
            source,
        }))
    }

    /// Apply an explicit operator rename and lock the title against automatic renames.
    async fn plan_thread_rename(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        title: String,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "thread title must not be empty",
            ));
        }
        let mut thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        sqlx::query(
            "UPDATE proj_threads SET title = ?, title_locked = 1, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(&title)
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.title = title.clone();
        thread.updated_at = now;

        let mut outcome = Outcome::accepted(thread_id);
        outcome
            .events
            .push(("thread_renamed", ServerEvent::ThreadRenamed { thread }));
        outcome.data = json!({ "thread_id": thread_id, "title": title });
        Ok(outcome)
    }

    /// Stamp a thread archived and commit its refreshed projection.
    ///
    /// A thread with a queued, preparing, running or approval-waiting turn is rejected without any
    /// mutation: archiving a live conversation would hide it from the listings that drive it.
    async fn plan_thread_archive(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(thread_lifecycle_busy(thread_id, "archived"));
        }
        sqlx::query("UPDATE proj_threads SET archived_at = ?, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.archived_at = Some(now);
        thread.updated_at = now;
        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));
        outcome.data = serde_json::to_value(&thread)?;
        Ok(outcome)
    }

    /// Clear a thread's archive marker and commit its refreshed projection.
    async fn plan_thread_unarchive(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(thread_lifecycle_busy(thread_id, "unarchived"));
        }
        sqlx::query(
            "UPDATE proj_threads SET archived_at = NULL, updated_at = ? WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.archived_at = None;
        thread.updated_at = now;
        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));
        outcome.data = serde_json::to_value(&thread)?;
        Ok(outcome)
    }

    /// Stamp a thread pinned and commit its refreshed projection.
    ///
    /// The pin time is the command's receipt time. An archived thread is rejected without any
    /// mutation, because arrangement commands only act on the active inbox.
    async fn plan_thread_pin(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(thread_arrangement_archived(thread_id, "pinned"));
        }
        sqlx::query("UPDATE proj_threads SET pinned_at = ?, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.pinned_at = Some(now);
        thread.updated_at = now;
        arrangement_accepted(thread)
    }

    /// Clear a thread's pin marker and commit its refreshed projection.
    async fn plan_thread_unpin(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        sqlx::query("UPDATE proj_threads SET pinned_at = NULL, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        thread.pinned_at = None;
        thread.updated_at = now;
        arrangement_accepted(thread)
    }

    /// Stamp a thread's snooze wake time and commit its refreshed projection.
    ///
    /// The wake time must be strictly in the future and no more than ten years ahead, validated
    /// against the command's receipt time so a request the picker produced earlier cannot land in
    /// the past. An archived thread is rejected like the pin command, without any mutation.
    async fn plan_thread_snooze(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        snoozed_until: i64,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if snoozed_until <= now || snoozed_until > now.saturating_add(MAX_SNOOZE_AHEAD_MS) {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a snooze must end strictly in the future and no more than ten years ahead",
            ));
        }
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        if thread.archived_at.is_some() {
            return Ok(thread_arrangement_archived(thread_id, "snoozed"));
        }
        sqlx::query(
            "UPDATE proj_threads SET snoozed_until = ?, updated_at = ? WHERE thread_id = ?",
        )
        .bind(snoozed_until)
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.snoozed_until = Some(snoozed_until);
        thread.updated_at = now;
        arrangement_accepted(thread)
    }

    /// Clear a thread's snooze wake time and commit its refreshed projection.
    async fn plan_thread_wake(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(thread_not_found(thread_id));
        };
        sqlx::query(
            "UPDATE proj_threads SET snoozed_until = NULL, updated_at = ? WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
        thread.snoozed_until = None;
        thread.updated_at = now;
        arrangement_accepted(thread)
    }

    /// Remove a thread and every row that belongs to it, committing one deletion event.
    ///
    /// Turns (queued ones included), approvals, checkpoints and pull-request rows go first, then
    /// the thread row. Project, workspace and filesystem state stay untouched. The provider session
    /// was already closed before this transaction opened.
    async fn plan_thread_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
    ) -> Result<Outcome, CoreError> {
        if load_thread(transaction, thread_id).await?.is_none() {
            return Ok(thread_not_found(thread_id));
        }
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(thread_lifecycle_busy(thread_id, "deleted"));
        }
        for statement in [
            "DELETE FROM proj_approvals WHERE thread_id = ?",
            "DELETE FROM proj_turns WHERE thread_id = ?",
            "DELETE FROM checkpoints WHERE thread_id = ?",
            "DELETE FROM proj_pull_requests WHERE thread_id = ?",
        ] {
            sqlx::query(statement)
                .bind(thread_id)
                .execute(&mut **transaction)
                .await?;
        }
        sqlx::query("DELETE FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "thread_deleted",
            ServerEvent::ThreadDeleted {
                thread_id: thread_id.to_owned(),
            },
        ));
        outcome.data = json!({ "thread_id": thread_id });
        Ok(outcome)
    }

    /// Close the provider session of a thread that is about to be deleted.
    ///
    /// Best-effort: the delete transaction decides whether the command is accepted, so a failure or
    /// a busy thread here must not become a command error. A thread with an active or queued turn is
    /// skipped so its delete rejection leaves a usable session behind.
    async fn close_thread_session_for_delete(&self, thread_id: &str) {
        let Ok(Some(thread)) = self.storage.get_thread(thread_id).await else {
            return;
        };
        let Some(session_id) = thread.provider_session_id.clone() else {
            return;
        };
        let busy = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
             AND status IN ('preparing', 'running', 'waiting_approval', 'queued')",
        )
        .bind(thread_id)
        .fetch_one(self.storage.read_pool())
        .await;
        if !matches!(busy, Ok(0)) {
            return;
        }
        match self.providers.get(&thread.provider) {
            Some(adapter) => {
                if let Err(error) = adapter.close_session(&session_id).await {
                    tracing::warn!(
                        provider = %thread.provider,
                        %session_id,
                        %error,
                        "closing the deleted thread's provider session failed"
                    );
                }
            }
            None => tracing::warn!(
                provider = %thread.provider,
                %session_id,
                "no adapter registered to close the deleted thread's provider session"
            ),
        }
    }

    /// Close the provider sessions of a project that is about to be deleted.
    ///
    /// Best-effort and guarded: a hidden project, a project with an active turn or a project with a
    /// running terminal session keeps its sessions, because the delete transaction will reject the
    /// command with no mutation. The checks mirror the ones the transaction repeats.
    async fn close_project_sessions_for_delete(&self, project_id: &str) {
        let hidden =
            sqlx::query_scalar::<_, i64>("SELECT hidden FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(self.storage.read_pool())
                .await;
        if !matches!(hidden, Ok(Some(0))) {
            return;
        }
        let busy = project_has_active_turns_read(self.storage.read_pool(), project_id).await;
        if !matches!(busy, Ok(false)) {
            return;
        }
        let workspaces = sqlx::query_scalar::<_, String>(
            "SELECT workspace_id FROM proj_workspaces WHERE project_id = ? \
             ORDER BY created_at, workspace_id",
        )
        .bind(project_id)
        .fetch_all(self.storage.read_pool())
        .await;
        let Ok(workspaces) = workspaces else {
            return;
        };
        for workspace_id in &workspaces {
            if !matches!(
                self.ports.quick_action.has_running_pty(workspace_id).await,
                Ok(false)
            ) {
                return;
            }
        }
        let rows = sqlx::query(
            "SELECT provider, provider_session_id FROM proj_threads WHERE project_id = ?",
        )
        .bind(project_id)
        .fetch_all(self.storage.read_pool())
        .await;
        let Ok(rows) = rows else {
            return;
        };
        for row in rows {
            let provider: String = match row.try_get("provider") {
                Ok(provider) => provider,
                Err(_) => continue,
            };
            let session_id: Option<String> = match row.try_get("provider_session_id") {
                Ok(session_id) => session_id,
                Err(_) => continue,
            };
            let Some(session_id) = session_id else {
                continue;
            };
            match self.providers.get(&provider) {
                Some(adapter) => {
                    if let Err(error) = adapter.close_session(&session_id).await {
                        tracing::warn!(
                            %provider,
                            %session_id,
                            %error,
                            "closing a deleted project thread's provider session failed"
                        );
                    }
                }
                None => tracing::warn!(
                    %provider,
                    %session_id,
                    "no adapter registered to close a deleted project thread's session"
                ),
            }
        }
    }

    /// Remove a project and every row that belongs to it, committing one deletion summary event.
    ///
    /// The hidden scratch project, a project with an active turn and a project whose workspace has a
    /// running terminal session are rejected with no mutation. On success the pending Quick Action
    /// approvals are cancelled in the same transaction, child rows are removed before their
    /// parents, and the project deletion is published with the cancellation summaries. Provider
    /// sessions and on-disk state were already handled outside the transaction. The committed
    /// `project_deleted` event is anchored on the project's most recently updated thread stream and
    /// falls back to the project id as the stream when the project has no threads, so a project
    /// without threads still publishes a summary event that global subscribers select by kind.
    async fn plan_project_delete(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let hidden =
            sqlx::query_scalar::<_, i64>("SELECT hidden FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?;
        let Some(hidden) = hidden else {
            return Ok(Outcome::rejected_with(
                project_id,
                ErrorCode::NotFound,
                format!("project `{project_id}` does not exist"),
            ));
        };
        if hidden != 0 {
            return Ok(Outcome::rejected_with(
                project_id,
                ErrorCode::InvalidState,
                "the hidden project cannot be deleted",
            ));
        }
        if project_has_active_turns(transaction, project_id).await? {
            return Ok(Outcome::rejected_with(
                project_id,
                ErrorCode::InvalidState,
                "a project with an active turn cannot be deleted",
            ));
        }
        let workspace_ids = sqlx::query_scalar::<_, String>(
            "SELECT workspace_id FROM proj_workspaces WHERE project_id = ? \
             ORDER BY created_at, workspace_id",
        )
        .bind(project_id)
        .fetch_all(&mut **transaction)
        .await?;
        for workspace_id in &workspace_ids {
            match self.ports.quick_action.has_running_pty(workspace_id).await {
                Ok(true) => {
                    return Ok(Outcome::rejected_with(
                        project_id,
                        ErrorCode::InvalidState,
                        "a project with a running terminal session cannot be deleted",
                    ));
                }
                Ok(false) => {}
                Err(error) => {
                    return Ok(Outcome::rejected_with(
                        project_id,
                        error.code,
                        error.message,
                    ));
                }
            }
        }

        let mut cancelled = Vec::new();
        for workspace_id in &workspace_ids {
            let sql = format!(
                "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
                 WHERE workspace_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
            );
            let rows = sqlx::query(AssertSqlSafe(sql))
                .bind(workspace_id)
                .fetch_all(&mut **transaction)
                .await?;
            for row in &rows {
                let mut approval = action_approval_from_row(row)?;
                sqlx::query(
                    "UPDATE proj_action_approvals SET status = 'cancelled', resolved_at = ? \
                     WHERE approval_id = ? AND status = 'pending'",
                )
                .bind(now)
                .bind(&approval.approval_id)
                .execute(&mut **transaction)
                .await?;
                approval.status = braid_protocol::domain::ActionApprovalStatus::Cancelled;
                approval.resolved_at = Some(now);
                cancelled.push((
                    approval.workspace_id.clone(),
                    action_approval_to_wire(&approval)?,
                ));
            }
        }

        let stream_thread_id = sqlx::query_scalar::<_, String>(
            "SELECT thread_id FROM proj_threads WHERE project_id = ? \
             ORDER BY updated_at DESC, thread_id LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(&mut **transaction)
        .await?;

        for statement in [
            "DELETE FROM proj_approvals WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM checkpoints WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_pull_requests WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM attachments WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_turns WHERE thread_id IN \
             (SELECT thread_id FROM proj_threads WHERE project_id = ?)",
            "DELETE FROM proj_action_approvals WHERE project_id = ?",
            "DELETE FROM proj_threads WHERE project_id = ?",
            "DELETE FROM proj_workspaces WHERE project_id = ?",
            "DELETE FROM proj_projects WHERE project_id = ?",
        ] {
            sqlx::query(statement)
                .bind(project_id)
                .execute(&mut **transaction)
                .await?;
        }

        let mut outcome =
            Outcome::accepted(stream_thread_id.unwrap_or_else(|| project_id.to_owned()));
        outcome.events.push((
            "project_deleted",
            ServerEvent::ProjectDeleted {
                project_id: project_id.to_owned(),
            },
        ));
        for (workspace_id, approval) in cancelled {
            outcome.events.push((
                "action_approval_resolved",
                ServerEvent::ActionApprovalResolved {
                    approval,
                    workspace_id,
                    pty_session_id: None,
                },
            ));
        }
        outcome.data = json!({ "project_id": project_id });
        Ok(outcome)
    }

    ///
    /// The reply is sent by the caller only after this returns, so a title change reaches the event
    /// stream before the effect that produced it is marked done. An automatic rename leaves a
    /// locked title untouched: the lock is checked inside the same transaction that would rewrite
    /// it, so a manual rename that commits first always wins.
    async fn rename_thread(
        &self,
        thread_id: String,
        title: String,
        auto: bool,
    ) -> Result<(), CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.write_pool().begin().await?;
        let mut thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if auto && title_is_locked(&mut transaction, &thread_id).await? {
            return Ok(());
        }
        sqlx::query("UPDATE proj_threads SET title = ?, updated_at = ? WHERE thread_id = ?")
            .bind(&title)
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
        thread.title = title;
        thread.updated_at = now;
        self.finalize(
            transaction,
            &thread_id,
            &[("thread_updated", ServerEvent::ThreadUpdated { thread })],
            None,
            now,
        )
        .await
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

    async fn execute(&self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Dispatch {
                    thread,
                    turn,
                    cwd,
                    handoff: summary,
                } => {
                    // The persisted turn keeps the operator's message; only the provider context
                    // carries the handoff, so a later read of the turn never shows injected text.
                    let mut dispatch_turn = turn;
                    if let Some(summary) = summary {
                        dispatch_turn.user_message.text =
                            format!("{summary}\n\n{}", dispatch_turn.user_message.text);
                    }
                    if let Err(error) = self.supervisor.dispatch(&thread, &dispatch_turn, cwd).await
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

    async fn plan_thread_create(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadCreateParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let project = sqlx::query(
            "SELECT root_path, default_branch, auto_worktree, hidden FROM proj_projects \
             WHERE project_id = ?",
        )
        .bind(&params.project_id)
        .fetch_optional(&mut **transaction)
        .await?;
        let Some(project) = project else {
            return Err(CoreError::InvalidInput(format!(
                "project `{}` does not exist",
                params.project_id
            )));
        };
        let project_root: String = project.try_get("root_path")?;
        let default_branch: String = project.try_get("default_branch")?;
        let auto_worktree: i64 = project.try_get("auto_worktree")?;
        let hidden: i64 = project.try_get("hidden")?;
        let main_workspace = main_workspace_id(transaction, &params.project_id)
            .await?
            .ok_or_else(|| CoreError::InvalidState("project has no main workspace".to_owned()))?;

        // A project whose root directory is not present cannot host a worktree; an explicit
        // worktree request then fails closed instead of silently creating the thread on `main`.
        let root_usable = Path::new(&project_root).is_dir();
        let requested = params.workspace_mode.unwrap_or(WorkspaceMode::Auto);
        let requested_worktree = match requested {
            WorkspaceMode::Main => false,
            WorkspaceMode::Worktree => {
                if !root_usable {
                    return Ok(Outcome::rejected_with(
                        "",
                        ErrorCode::GitUnavailable,
                        format!(
                            "project `{}` is not a repository this host can isolate",
                            params.project_id
                        ),
                    ));
                }
                true
            }
            WorkspaceMode::Auto | WorkspaceMode::Unknown => root_usable && auto_worktree != 0,
        };
        // The hidden space always binds its single main workspace: its root is a shared scratch
        // directory, so an explicit worktree request never forks or fails a checkout there.
        let use_worktree = requested_worktree && hidden == 0;

        let thread_id = uuid::Uuid::now_v7().to_string();
        let mut created_workspace: Option<Workspace> = None;
        let workspace_id = if use_worktree {
            let workspace_id = uuid::Uuid::now_v7().to_string();
            let checkout = match self
                .ports
                .git
                .create_worktree(WorktreeRequest {
                    project_id: params.project_id.clone(),
                    repository_root: PathBuf::from(&project_root),
                    base_branch: default_branch.clone(),
                    thread_id: thread_id.clone(),
                    branch_prefix: params.title.clone(),
                    workspace_id: workspace_id.clone(),
                })
                .await
            {
                Ok(checkout) => checkout,
                Err(error) => {
                    return Ok(Outcome::rejected_with("", error.code, error.message));
                }
            };
            let workspace = Workspace {
                workspace_id,
                project_id: params.project_id.clone(),
                kind: WorkspaceKind::Worktree,
                status: WorkspaceStatus::Active,
                branch_name: checkout.branch_name,
                worktree_path: checkout.worktree_path.to_string_lossy().to_string(),
                created_at: now,
                updated_at: now,
                base_branch: Some(default_branch.clone()),
            };
            sqlx::query(
                "INSERT INTO proj_workspaces \
                 (workspace_id, project_id, kind, status, branch_name, worktree_path, \
                  created_at, updated_at, base_branch) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&workspace.workspace_id)
            .bind(&workspace.project_id)
            .bind(workspace.kind.as_str())
            .bind(workspace.status.as_str())
            .bind(&workspace.branch_name)
            .bind(&workspace.worktree_path)
            .bind(workspace.created_at)
            .bind(workspace.updated_at)
            .bind(&workspace.base_branch)
            .execute(&mut **transaction)
            .await?;
            created_workspace = Some(workspace.clone());
            workspace.workspace_id
        } else {
            main_workspace
        };

        let thread = Thread {
            thread_id,
            project_id: params.project_id,
            workspace_id,
            title: params.title,
            status: ThreadStatus::Idle,
            provider: params.provider,
            provider_session_id: None,
            model: params.model,
            reasoning_effort: params.reasoning_effort,
            permission_mode: params.permission_mode,
            interaction_mode: params.interaction_mode,
            queue_held: false,
            last_event_seq: 0,
            updated_at: now,
            archived_at: None,
            pinned_at: None,
            snoozed_until: None,
            forked_from_thread_id: None,
        };
        insert_thread(transaction, &thread).await?;

        let data = serde_json::to_value(&thread)?;
        let mut outcome = Outcome::accepted(thread.thread_id.clone());
        outcome.events.push((
            "thread_created",
            ServerEvent::ThreadCreated {
                thread: thread.clone(),
            },
        ));
        outcome.data = data;

        // Setup actions belong to the isolated checkout that was just created; a thread created on
        // `main` or attached to an existing worktree never re-triggers them.
        if let Some(workspace) = &created_workspace {
            self.apply_setup_actions(
                transaction,
                &thread,
                workspace,
                &project_root,
                &mut outcome,
                now,
            )
            .await?;
            // A fresh checkout starts with no pull request stack of its own, so the first read is
            // scheduled with the checkout instead of waiting for the first completed turn.
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "sync_pr",
                    Some(&format!("thread:{}", thread.thread_id)),
                    json!({ "thread_id": &thread.thread_id }),
                    PR_SYNC_RETRIES,
                )
                .await?;
        }
        Ok(outcome)
    }

    /// Evaluate `setup_actions` for a newly created isolated worktree.
    ///
    /// A trusted action starts its terminal immediately and announces the update; an untrusted or
    /// hash-changed action becomes a pending approval. Nothing here fails thread creation: a
    /// refused or unstartable setup action is recorded as a warning activity instead.
    async fn apply_setup_actions(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread: &Thread,
        workspace: &Workspace,
        project_root: &str,
        outcome: &mut Outcome,
        now: i64,
    ) -> Result<(), CoreError> {
        let root = Path::new(&workspace.worktree_path);
        let config = parse_workspace_config(&workspace_config_path(root));
        let mut setup_actions = Vec::new();
        for warning in &config.warnings {
            outcome.events.push((
                "activity",
                ServerEvent::Activity {
                    activity: setup_warning_activity(thread, warning, now),
                },
            ));
        }
        if config.parse_failed {
            push_worktree_setup_card(thread, workspace, setup_actions, now, outcome)?;
            return Ok(());
        }
        for action_id in &config.setup_action_ids {
            let commands: Vec<QuickActionCommand> = config
                .actions
                .iter()
                .filter(|command| &command.action_id == action_id)
                .cloned()
                .collect();
            if commands.is_empty() {
                continue;
            }
            let command_sha256 = canonical_sha256(action_id, &commands);
            let trusted = matches!(
                self.trust
                    .status(Path::new(project_root), action_id, &command_sha256),
                Ok(QuickActionTrustStatus::Trusted)
            );
            if trusted {
                let request = QuickActionSpawnRequest {
                    workspace_id: workspace.workspace_id.clone(),
                    worktree_path: root.to_path_buf(),
                    action_id: action_id.clone(),
                    commands: commands.clone(),
                };
                match self.ports.quick_action.spawn_action(request).await {
                    Ok(pty_session_id) => {
                        // A terminal that is no longer running cannot be reported as a running
                        // setup action; the card keeps its id while naming the output as gone.
                        let running = self
                            .ports
                            .quick_action
                            .has_running_pty(&workspace.workspace_id)
                            .await
                            .unwrap_or(false);
                        setup_actions.push(WorktreeSetupAction {
                            action_id: action_id.clone(),
                            commands,
                            status: if running {
                                WorktreeSetupStatus::Running
                            } else {
                                WorktreeSetupStatus::Succeeded
                            },
                            pty_session_id: Some(pty_session_id),
                            output_available: running,
                            reason: (!running).then(|| {
                                "the setup terminal is no longer running and its output is \
                                 unavailable"
                                    .to_owned()
                            }),
                        });
                        outcome.events.push((
                            "quick_actions_updated",
                            ServerEvent::QuickActionsUpdated {
                                workspace_id: workspace.workspace_id.clone(),
                            },
                        ));
                    }
                    Err(error) => {
                        setup_actions.push(WorktreeSetupAction {
                            action_id: action_id.clone(),
                            commands,
                            status: WorktreeSetupStatus::Failed,
                            pty_session_id: None,
                            output_available: false,
                            reason: Some(error.message.clone()),
                        });
                        let warning = TrustWarning {
                            action_id: action_id.clone(),
                            message: format!(
                                "setup action `{action_id}` could not start: {}",
                                error.message
                            ),
                        };
                        outcome.events.push((
                            "activity",
                            ServerEvent::Activity {
                                activity: setup_warning_activity(thread, &warning, now),
                            },
                        ));
                    }
                }
                continue;
            }
            setup_actions.push(WorktreeSetupAction {
                action_id: action_id.clone(),
                commands: commands.clone(),
                status: WorktreeSetupStatus::PendingApproval,
                pty_session_id: None,
                output_available: false,
                reason: None,
            });
            let record = ActionApprovalRecord {
                approval_id: uuid::Uuid::now_v7().to_string(),
                project_id: thread.project_id.clone(),
                workspace_id: workspace.workspace_id.clone(),
                thread_id: Some(thread.thread_id.clone()),
                action_id: action_id.clone(),
                canonical_commands_json: serde_json::to_string(&commands)?,
                command_sha256,
                status: ActionApprovalStatus::Pending,
                outcome: None,
                created_at: now,
                resolved_at: None,
            };
            insert_action_approval(transaction, &record).await?;
            outcome.events.push((
                "action_approval_requested",
                ServerEvent::ActionApprovalRequested {
                    approval: action_approval_to_wire(&record)?,
                    workspace_id: workspace.workspace_id.clone(),
                    pty_session_id: None,
                },
            ));
        }
        push_worktree_setup_card(thread, workspace, setup_actions, now, outcome)?;
        Ok(())
    }

    async fn plan_message_submit(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: MessageSubmitParams,
        now: i64,
        handoff: Option<PreparedHandoff>,
    ) -> Result<Outcome, CoreError> {
        if params.message.text.trim().is_empty() {
            return Ok(Outcome {
                thread_id: params.thread_id,
                events: Vec::new(),
                notices: Vec::new(),
                data: json!({}),
                actions: Vec::new(),
                status: CommandStatus::Rejected,
                error: Some(ErrorBody {
                    code: ErrorCode::ValidationFailed,
                    message: "message text must not be empty".to_owned(),
                    detail: None,
                }),
                terminal_cleanup: None,
            });
        }
        if !attachments_belong_to_thread(
            &self.storage,
            &params.thread_id,
            &params.message.attachments,
        )
        .await?
        {
            return Ok(Outcome::rejected_with(
                params.thread_id,
                ErrorCode::ValidationFailed,
                "an attachment does not belong to this thread",
            ));
        }
        let thread = load_thread(transaction, &params.thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread.thread_id,
                ErrorCode::InvalidState,
                "a message cannot be submitted to a workspace that is no longer active",
            ));
        }
        let mut thread_after = thread.clone();
        // Each override touches only its own column, so a client that changes one axis never
        // silently rewrites the other one from a stale view.
        if let Some(permission_mode) = params.permission_mode {
            sqlx::query(
                "UPDATE proj_threads SET permission_mode = ?, updated_at = ? WHERE thread_id = ?",
            )
            .bind(permission_mode.as_str())
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            thread_after.permission_mode = permission_mode;
        }
        if let Some(interaction_mode) = params.interaction_mode {
            sqlx::query(
                "UPDATE proj_threads SET interaction_mode = ?, updated_at = ? WHERE thread_id = ?",
            )
            .bind(interaction_mode.as_str())
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            thread_after.interaction_mode = interaction_mode;
        }
        let modes_changed = thread_after.permission_mode != thread.permission_mode
            || thread_after.interaction_mode != thread.interaction_mode;
        thread_after.updated_at = now;

        let provider = params
            .provider
            .clone()
            .unwrap_or_else(|| thread.provider.clone());
        let mut replaced_session = None;
        if provider != thread.provider
            && let Some(session_id) = thread.provider_session_id.clone()
        {
            sqlx::query(
                "UPDATE proj_threads SET provider_session_id = NULL, updated_at = ? \
                     WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread.thread_id)
            .execute(&mut **transaction)
            .await?;
            thread_after.provider_session_id = None;
            replaced_session = Some((thread.provider.clone(), session_id));
        }

        let turns = list_turns(transaction, &thread.thread_id).await?;
        // A turn whose persisted status is already terminal but whose provider run is still
        // supervised is in stop teardown: the supervisor drops it only once the provider reports
        // back or its process ends, so a concurrent submission must not start beside it.
        let active_turn = turns
            .iter()
            .filter(|turn| is_active(turn.status))
            .min_by_key(|turn| turn.ordinal)
            .map(|turn| ActiveTurn {
                turn_id: turn.turn_id.clone(),
                status: turn.status,
                provider: turn.provider.clone(),
                stopping: false,
            })
            .or_else(|| {
                turns
                    .iter()
                    .filter(|turn| {
                        is_terminal(turn.status) && self.supervisor.is_active(&turn.turn_id)
                    })
                    .min_by_key(|turn| turn.ordinal)
                    .map(|turn| ActiveTurn {
                        turn_id: turn.turn_id.clone(),
                        status: turn.status,
                        provider: turn.provider.clone(),
                        stopping: true,
                    })
            });
        // Capabilities belong to the provider the submitted turn will actually run on.
        let caps = self
            .providers
            .get(&provider)
            .map(|adapter| adapter.capabilities())
            .unwrap_or_default();
        let request = DispatchRequest {
            requested: params.dispatch_mode,
            intent: params.delivery_intent,
            provider: params.provider.clone(),
            text: params.message.text.clone(),
        };
        let decision =
            dispatch_policy::decide(active_turn.as_ref(), &caps, &request, &thread.provider);

        let ordinal = turns.iter().map(|turn| turn.ordinal).max().unwrap_or(0) + 1;
        let model = params.model.clone().unwrap_or_else(|| thread.model.clone());
        let effort = params
            .reasoning_effort
            .clone()
            .or_else(|| thread.reasoning_effort.clone());
        let mut outcome = Outcome::accepted(thread.thread_id.clone());
        if let Some((provider, session_id)) = replaced_session {
            // Runs before any dispatch of the new provider's turn.
            outcome.actions.push(Action::CloseProviderSession {
                provider,
                session_id,
            });
        }

        match decision {
            dispatch_policy::DispatchDecision::StartImmediately => {
                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Preparing,
                    None,
                    None,
                    provider.clone(),
                    model.clone(),
                    effort.clone(),
                    params.message.clone(),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', queue_held = 0, provider = ?, \
                     model = ?, reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&provider)
                .bind(&model)
                .bind(&effort)
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;

                thread_after.status = ThreadStatus::Preparing;
                thread_after.queue_held = false;
                thread_after.provider = provider;
                thread_after.model = model;
                thread_after.reasoning_effort = effort;
                thread_after.updated_at = now;
                let cwd = thread_cwd(transaction, &thread_after).await?;

                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: turn.clone() },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                if let Some(handoff) = &handoff {
                    outcome.events.push((
                        "activity",
                        ServerEvent::Activity {
                            activity: handoff_activity(
                                &thread.thread_id,
                                &turn.turn_id,
                                handoff,
                                now,
                            ),
                        },
                    ));
                }
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after.clone()),
                    turn: Box::new(turn.clone()),
                    cwd,
                    handoff: handoff.as_ref().map(|handoff| handoff.summary.clone()),
                });
                outcome.data = json!({
                    "dispatch": "start_immediately",
                    "turn_id": turn.turn_id,
                    "queued_turn_id": Value::Null,
                });
            }
            dispatch_policy::DispatchDecision::SteerActive { target_turn_id } => {
                let resolved_attachments = match self
                    .storage
                    .resolve_attachments(&thread.thread_id, &params.message.attachments)
                    .await
                {
                    Ok(resolved) => resolved,
                    Err(CoreError::InvalidInput(message)) => {
                        return Ok(Outcome::rejected_with(
                            thread.thread_id,
                            ErrorCode::ValidationFailed,
                            message,
                        ));
                    }
                    Err(error) => return Err(error),
                };
                outcome.actions.push(Action::Steer {
                    turn_id: target_turn_id.clone(),
                    input: SteerInput {
                        text: params.message.text.clone(),
                        attachments: params.message.attachments.clone(),
                        resolved_attachments,
                    },
                });
                outcome.data = json!({
                    "dispatch": "steer_active",
                    "turn_id": target_turn_id,
                    "queued_turn_id": Value::Null,
                });
            }
            dispatch_policy::DispatchDecision::StageForReady { target_turn_id } => {
                // A staged turn runs only after the active turn, so the prepared handoff is
                // stored with the queued message instead of being injected at dispatch time.
                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Queued,
                    None,
                    Some(target_turn_id.clone()),
                    provider,
                    model,
                    effort,
                    queued_user_message(&params.message, handoff.as_ref()),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                outcome.events.push((
                    "turn_queued",
                    ServerEvent::TurnQueued { turn: turn.clone() },
                ));
                if let Some(handoff) = &handoff {
                    outcome.events.push((
                        "activity",
                        ServerEvent::Activity {
                            activity: handoff_activity(
                                &thread.thread_id,
                                &turn.turn_id,
                                handoff,
                                now,
                            ),
                        },
                    ));
                }
                outcome.data = json!({
                    "dispatch": "stage_for_ready",
                    "turn_id": target_turn_id,
                    "queued_turn_id": turn.turn_id,
                });
            }
            dispatch_policy::DispatchDecision::QueueAfterActive => {
                let position = turns
                    .iter()
                    .filter(|turn| {
                        turn.status == TurnStatus::Queued && turn.steer_when_ready_turn_id.is_none()
                    })
                    .filter_map(|turn| turn.queue_position)
                    .max()
                    .unwrap_or(0)
                    + 1;
                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Queued,
                    Some(position),
                    None,
                    provider,
                    model,
                    effort,
                    queued_user_message(&params.message, handoff.as_ref()),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                sqlx::query(
                    "UPDATE proj_threads SET queue_held = 0, updated_at = ? WHERE thread_id = ?",
                )
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;
                thread_after.queue_held = false;
                thread_after.updated_at = now;

                let queued_turn_ids = queued_ids(transaction, &thread.thread_id).await?;
                outcome.events.push((
                    "turn_queued",
                    ServerEvent::TurnQueued { turn: turn.clone() },
                ));
                if let Some(handoff) = &handoff {
                    outcome.events.push((
                        "activity",
                        ServerEvent::Activity {
                            activity: handoff_activity(
                                &thread.thread_id,
                                &turn.turn_id,
                                handoff,
                                now,
                            ),
                        },
                    ));
                }
                outcome.events.push((
                    "queue_changed",
                    ServerEvent::QueueChanged {
                        thread_id: thread.thread_id.clone(),
                        queue_held: false,
                        queued_turn_ids,
                    },
                ));
                outcome.data = json!({
                    "dispatch": "queue_after_active",
                    "turn_id": Value::Null,
                    "queued_turn_id": turn.turn_id,
                });
            }
            dispatch_policy::DispatchDecision::RestartActive { target_turn_id } => {
                let target = turns
                    .iter()
                    .find(|turn| turn.turn_id == target_turn_id)
                    .cloned()
                    .ok_or_else(|| {
                        CoreError::InvalidState(format!(
                            "turn `{target_turn_id}` is no longer active"
                        ))
                    })?;
                sqlx::query(
                    "UPDATE proj_turns SET status = 'cancelled', finished_at = ? WHERE turn_id = ?",
                )
                .bind(now)
                .bind(&target.turn_id)
                .execute(&mut **transaction)
                .await?;
                let mut cancelled = target;
                cancelled.status = TurnStatus::Cancelled;
                cancelled.finished_at = Some(now);

                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Preparing,
                    None,
                    None,
                    provider.clone(),
                    model.clone(),
                    effort.clone(),
                    params.message.clone(),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', queue_held = 0, provider = ?, \
                     model = ?, reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&provider)
                .bind(&model)
                .bind(&effort)
                .bind(now)
                .bind(&thread.thread_id)
                .execute(&mut **transaction)
                .await?;

                thread_after.status = ThreadStatus::Preparing;
                thread_after.queue_held = false;
                thread_after.provider = provider;
                thread_after.model = model;
                thread_after.reasoning_effort = effort;
                thread_after.updated_at = now;
                let cwd = thread_cwd(transaction, &thread_after).await?;

                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated {
                        turn: cancelled.clone(),
                    },
                ));
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: turn.clone() },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                if let Some(handoff) = &handoff {
                    outcome.events.push((
                        "activity",
                        ServerEvent::Activity {
                            activity: handoff_activity(
                                &thread.thread_id,
                                &turn.turn_id,
                                handoff,
                                now,
                            ),
                        },
                    ));
                }
                outcome.actions.push(Action::Cancel {
                    turn_id: cancelled.turn_id,
                });
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after.clone()),
                    turn: Box::new(turn.clone()),
                    cwd,
                    handoff: handoff.as_ref().map(|handoff| handoff.summary.clone()),
                });
                outcome.data = json!({
                    "dispatch": "restart_active",
                    "turn_id": turn.turn_id,
                });
            }
        }
        if modes_changed {
            outcome.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after,
                },
            ));
        }
        Ok(outcome)
    }

    async fn plan_turn_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        hold_queue: bool,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let turn = load_turn(transaction, turn_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected(
                thread_id,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        let mut outcome = Outcome::accepted(thread_id);

        if is_active(turn.status) {
            let outputs = self.snapshot_outputs(thread_id, turn_id).await;
            let cancelled = Storage::update_turn_outputs_in_tx(
                transaction,
                turn_id,
                TurnStatus::Cancelled,
                outputs.assistant_message.as_deref(),
                outputs.reasoning_summary.as_deref(),
                outputs.assistant_blob_sha256.as_deref(),
                &outputs.tool_calls,
                None,
                turn.error_code.as_deref(),
                now,
            )
            .await?;

            let held = hold_queue || thread.queue_held;
            sqlx::query(
                "UPDATE proj_threads SET status = 'idle', queue_held = ?, updated_at = ? \
                 WHERE thread_id = ?",
            )
            .bind(if held { 1i64 } else { 0 })
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;
            outcome.actions.push(Action::Cancel {
                turn_id: turn_id.to_owned(),
            });

            let approvals = cancel_pending_approvals(transaction, thread_id, turn_id, now).await?;

            outcome
                .events
                .push(("turn_updated", ServerEvent::TurnUpdated { turn: cancelled }));

            let closed_children = subagents::close_turn_child_runs(
                transaction,
                turn_id,
                SubagentStatus::Cancelled,
                now,
            )
            .await?;
            for run in closed_children {
                outcome.events.push((
                    "subagent_completed",
                    ServerEvent::SubagentCompleted {
                        thread_id: run.thread_id.clone(),
                        run,
                    },
                ));
            }

            let mut dequeued = None;
            if !hold_queue {
                dequeued = auto_dequeue(transaction, thread_id, now).await?;
            }
            for approval in &approvals {
                outcome.events.push((
                    "approval_resolved",
                    ServerEvent::ApprovalResolved {
                        approval: approval.clone(),
                    },
                ));
            }

            let thread_after = match &dequeued {
                Some((_, thread_after)) => thread_after.clone(),
                None => load_thread(transaction, thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?,
            };
            outcome.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            // A cancel that keeps the queue sends its one queue event here; demotion to a plain
            // queue belongs to the failure paths, which can never hold a queue that way.
            if hold_queue {
                let queued_turn_ids = queued_ids(transaction, thread_id).await?;
                outcome.events.push((
                    "queue_changed",
                    ServerEvent::QueueChanged {
                        thread_id: thread_id.to_owned(),
                        queue_held: held,
                        queued_turn_ids,
                    },
                ));
            }
            if let Some((next, thread_after)) = dequeued {
                let cwd = thread_cwd(transaction, &thread_after).await?;
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: next.clone() },
                ));
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(next),
                    cwd,
                    handoff: None,
                });
            }

            outcome.terminal_cleanup = Some(TerminalCleanup {
                thread_id: thread_id.to_owned(),
                cancelled_approvals: approvals,
            });
            outcome.data = json!({ "turn_id": turn_id, "status": "cancelled" });
        } else if turn.status == TurnStatus::Queued {
            sqlx::query(
                "UPDATE proj_turns SET queue_position = NULL, steer_when_ready_turn_id = NULL \
                 WHERE turn_id = ?",
            )
            .bind(turn_id)
            .execute(&mut **transaction)
            .await?;
            let cancelled = Storage::update_turn_outputs_in_tx(
                transaction,
                turn_id,
                TurnStatus::Cancelled,
                None,
                None,
                None,
                &[],
                None,
                turn.error_code.as_deref(),
                now,
            )
            .await?;
            outcome.events.push((
                "turn_updated",
                ServerEvent::TurnUpdated {
                    turn: cancelled.clone(),
                },
            ));
            let queued_turn_ids = queued_ids(transaction, thread_id).await?;
            outcome.events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.to_owned(),
                    queue_held: thread.queue_held,
                    queued_turn_ids,
                },
            ));
            outcome.data = json!({ "turn_id": cancelled.turn_id, "status": "cancelled" });
        } else {
            outcome.data = json!({ "turn_id": turn.turn_id, "status": turn.status.as_str() });
        }
        Ok(outcome)
    }

    async fn plan_queued_turn_cancel(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let turn = load_turn(transaction, turn_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected(
                thread_id,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        let mut outcome = Outcome::accepted(thread_id);
        if turn.status != TurnStatus::Queued {
            outcome.data = json!({ "turn_id": turn_id, "status": turn.status.as_str() });
            return Ok(outcome);
        }

        sqlx::query(
            "UPDATE proj_turns SET queue_position = NULL, steer_when_ready_turn_id = NULL \
             WHERE turn_id = ?",
        )
        .bind(turn_id)
        .execute(&mut **transaction)
        .await?;
        let cancelled = Storage::update_turn_outputs_in_tx(
            transaction,
            turn_id,
            TurnStatus::Cancelled,
            None,
            None,
            None,
            &[],
            None,
            turn.error_code.as_deref(),
            now,
        )
        .await?;
        outcome.events.push((
            "turn_updated",
            ServerEvent::TurnUpdated {
                turn: cancelled.clone(),
            },
        ));
        let queued_turn_ids = queued_ids(transaction, thread_id).await?;
        outcome.events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.to_owned(),
                queue_held: thread.queue_held,
                queued_turn_ids,
            },
        ));
        outcome.data = json!({ "turn_id": cancelled.turn_id, "status": "cancelled" });
        Ok(outcome)
    }

    async fn plan_queue_resume(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let thread = load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a queue cannot be resumed on a workspace that is no longer active",
            ));
        }
        sqlx::query("UPDATE proj_threads SET queue_held = 0, updated_at = ? WHERE thread_id = ?")
            .bind(now)
            .bind(thread_id)
            .execute(&mut **transaction)
            .await?;

        let turns = list_turns(transaction, thread_id).await?;
        let has_active = turns.iter().any(|turn| is_active(turn.status));
        let dequeued = if has_active {
            None
        } else {
            auto_dequeue(transaction, thread_id, now).await?
        };

        let mut outcome = Outcome::accepted(thread_id);
        let queued_turn_ids = queued_ids(transaction, thread_id).await?;
        outcome.events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.to_owned(),
                queue_held: false,
                queued_turn_ids,
            },
        ));
        if let Some((next, thread_after)) = dequeued {
            let cwd = thread_cwd(transaction, &thread_after).await?;
            outcome.events.push((
                "turn_started",
                ServerEvent::TurnStarted { turn: next.clone() },
            ));
            outcome.events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            outcome.actions.push(Action::Dispatch {
                thread: Box::new(thread_after),
                turn: Box::new(next),
                cwd,
                handoff: None,
            });
        }
        outcome.data = json!({ "queue_held": false });
        Ok(outcome)
    }

    async fn plan_approval_respond(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
        client_id: Option<String>,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let mut approval = load_approval(transaction, approval_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        if approval.thread_id != thread_id {
            return Ok(Outcome::rejected(
                thread_id,
                format!("approval `{approval_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if approval.status != ApprovalStatus::Pending {
            let mut outcome = Outcome::accepted(approval.thread_id.clone());
            outcome.status = CommandStatus::AlreadyAccepted;
            outcome.data = json!({
                "status": approval.status.as_str(),
                "already_resolved": true,
            });
            return Ok(outcome);
        }

        // A child approval that arrives after its run already ended can never reach a live provider
        // transport, so it is recorded as cancelled and the finished run keeps its state and items.
        if let Some(subagent_id) = approval.subagent_id.clone()
            && let Some(run) = Storage::get_subagent_in_tx(transaction, &subagent_id).await?
            && subagents::run_is_terminal(run.status)
        {
            let mut late = decision.clone();
            late.outcome = ApprovalOutcome::Cancelled;
            sqlx::query(
                "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, \
                 resolved_by_client = ?, resolved_at = ? WHERE approval_id = ?",
            )
            .bind(serde_json::to_string(&late)?)
            .bind(client_id.as_deref())
            .bind(now)
            .bind(approval_id)
            .execute(&mut **transaction)
            .await?;
            approval.status = ApprovalStatus::Cancelled;
            approval.decision = Some(late);
            approval.resolved_by_client = client_id;
            approval.resolved_at = Some(now);
            let mut outcome = Outcome::accepted(approval.thread_id.clone());
            outcome.data = json!({
                "status": "cancelled",
                "no_longer_actionable": true,
                "subagent_id": subagent_id,
            });
            outcome.events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved { approval },
            ));
            return Ok(outcome);
        }

        let kind = approval.kind;
        let submission = if kind == ApprovalKind::UserInputQuestion {
            match question_submission(&approval.request.payload, &decision) {
                Some(submission) => Some(submission),
                None => {
                    return Ok(Outcome::rejected_with(
                        thread_id,
                        ErrorCode::ValidationFailed,
                        "every required question needs a non-blank answer before it can be \
                         resolved",
                    ));
                }
            }
        } else {
            None
        };
        let status = resolved_status(decision.outcome);
        sqlx::query(
            "UPDATE proj_approvals SET status = ?, decision_json = ?, resolved_by_client = ?, \
             resolved_at = ? WHERE approval_id = ?",
        )
        .bind(status.as_str())
        .bind(serde_json::to_string(&decision)?)
        .bind(client_id.as_deref())
        .bind(now)
        .bind(approval_id)
        .execute(&mut **transaction)
        .await?;
        approval.status = status;
        approval.decision = Some(decision.clone());
        approval.resolved_by_client = client_id;
        approval.resolved_at = Some(now);

        sqlx::query(
            "UPDATE proj_turns SET status = 'running' \
             WHERE turn_id = ? AND status = 'waiting_approval'",
        )
        .bind(&approval.turn_id)
        .execute(&mut **transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'working', updated_at = ? WHERE thread_id = ?",
        )
        .bind(now)
        .bind(&approval.thread_id)
        .execute(&mut **transaction)
        .await?;

        let request_id = approval_id
            .split_once(':')
            .map(|(_, request)| request.to_owned())
            .unwrap_or_else(|| approval_id.to_owned());
        let reply_status = match status {
            ApprovalStatus::Denied => "denied",
            ApprovalStatus::Answered => "answered",
            _ => "approved",
        };
        let thread_after = load_thread(transaction, &approval.thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let mut outcome = Outcome::accepted(approval.thread_id.clone());
        if decision.outcome == ApprovalOutcome::Answered
            && let Some(submission) = submission.as_ref()
        {
            outcome.events.push((
                "activity",
                ServerEvent::Activity {
                    activity: user_question_activity(&approval, submission, now),
                },
            ));
        }
        outcome.events.push((
            "approval_resolved",
            ServerEvent::ApprovalResolved { approval },
        ));
        outcome.events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread_after,
            },
        ));
        outcome.actions.push(Action::ResolveApproval {
            request_id,
            kind,
            decision,
        });
        outcome.data = json!({
            "status": reply_status,
            "already_resolved": false,
        });
        Ok(outcome)
    }

    /// Edit the text and attachments of one ordinary queued turn.
    async fn plan_queued_turn_edit(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        message: UserMessage,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "queued turns cannot change on a workspace that is no longer active",
            ));
        }
        if message.text.trim().is_empty() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "message text must not be empty",
            ));
        }
        let Some(mut turn) = load_turn(transaction, turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{turn_id}` does not exist"),
            ));
        };
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if turn.steer_when_ready_turn_id.is_some() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a staged turn cannot be edited before it is steered",
            ));
        }
        if turn.status != TurnStatus::Queued {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only a queued turn can be edited",
            ));
        }
        if !attachments_belong_to_thread(&self.storage, thread_id, &message.attachments).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "every attachment must exist and belong to this thread",
            ));
        }

        sqlx::query("UPDATE proj_turns SET user_message_json = ? WHERE turn_id = ?")
            .bind(serde_json::to_string(&message)?)
            .bind(turn_id)
            .execute(&mut **transaction)
            .await?;
        turn.user_message = message;

        let mut outcome = Outcome::accepted(thread_id);
        outcome.events.push((
            "turn_updated",
            ServerEvent::TurnUpdated { turn: turn.clone() },
        ));
        outcome
            .events
            .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
        outcome.data = serde_json::to_value(&turn)?;
        Ok(outcome)
    }

    /// Rewrite the dense positions of the thread's ordinary queued turns.
    async fn plan_queued_turn_reorder(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        ordered_turn_ids: Vec<String>,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a queue cannot be reordered on a workspace that is no longer active",
            ));
        }
        let all_turns = list_turns(transaction, thread_id).await?;
        let ordinary = ordinary_queued_in_order(transaction, thread_id).await?;
        let expected: Vec<String> = ordered_turn_ids.clone();
        let mut seen = std::collections::HashSet::new();
        for turn_id in &ordered_turn_ids {
            if !seen.insert(turn_id.clone()) {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    "a reordered queue may not repeat a turn",
                ));
            }
            let Some(turn) = all_turns.iter().find(|turn| &turn.turn_id == turn_id) else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    format!("turn `{turn_id}` does not belong to this queue"),
                ));
            };
            if turn.status != TurnStatus::Queued {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "only queued turns can be reordered",
                ));
            }
            if turn.steer_when_ready_turn_id.is_some() {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a staged turn is not part of the ordinary queue",
                ));
            }
        }
        if expected.len() != ordinary.len() || seen.len() != ordinary.len() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                "a reorder must list every ordinary queued turn exactly once",
            ));
        }

        let mut queued_turns = Vec::with_capacity(ordered_turn_ids.len());
        for (index, turn_id) in ordered_turn_ids.iter().enumerate() {
            let position = index as u32 + 1;
            sqlx::query("UPDATE proj_turns SET queue_position = ? WHERE turn_id = ?")
                .bind(i64::from(position))
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
            let mut turn = ordinary
                .iter()
                .find(|turn| &turn.turn_id == turn_id)
                .cloned()
                .ok_or_else(|| {
                    CoreError::InvalidState("queue changed while reordering".to_owned())
                })?;
            turn.queue_position = Some(position);
            queued_turns.push(turn);
        }

        let mut outcome = Outcome::accepted(thread_id);
        for turn in &queued_turns {
            outcome.events.push((
                "turn_updated",
                ServerEvent::TurnUpdated { turn: turn.clone() },
            ));
        }
        outcome
            .events
            .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
        outcome.data = serde_json::to_value(QueueReorderResult {
            thread_id: thread_id.to_owned(),
            queued_turns,
        })?;
        Ok(outcome)
    }

    /// Promote one ordinary queued turn into the thread's dispatch flow.
    async fn plan_queued_turn_promote(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        turn_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if !workspace_is_active(transaction, &thread.workspace_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a queued turn cannot be promoted on a workspace that is no longer active",
            ));
        }
        let Some(turn) = load_turn(transaction, turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{turn_id}` does not exist"),
            ));
        };
        if turn.thread_id != thread_id {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::ValidationFailed,
                format!("turn `{turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if turn.steer_when_ready_turn_id.is_some() || turn.status != TurnStatus::Queued {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only an ordinary queued turn can be promoted",
            ));
        }

        let turns = list_turns(transaction, thread_id).await?;
        let active = active_turn(&turns, |turn_id| self.supervisor.is_active(turn_id));
        let caps = self
            .providers
            .get(&turn.provider)
            .map(|adapter| adapter.capabilities())
            .unwrap_or_default();
        let request = DispatchRequest {
            requested: braid_protocol::domain::DispatchMode::SteerActive,
            intent: braid_protocol::domain::DeliveryIntent::Explicit,
            provider: Some(turn.provider.clone()),
            text: turn.user_message.text.clone(),
        };
        let decision = dispatch_policy::decide(active.as_ref(), &caps, &request, &thread.provider);

        let mut outcome = Outcome::accepted(thread_id);
        match decision {
            dispatch_policy::DispatchDecision::SteerActive { target_turn_id } => {
                sqlx::query(
                    "UPDATE proj_turns SET status = 'completed', queue_position = NULL, \
                     finished_at = ? WHERE turn_id = ?",
                )
                .bind(now)
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated {
                        turn: promoted.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                let resolved_attachments = match self
                    .storage
                    .resolve_attachments(thread_id, &turn.user_message.attachments)
                    .await
                {
                    Ok(resolved) => resolved,
                    Err(CoreError::InvalidInput(message)) => {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            message,
                        ));
                    }
                    Err(error) => return Err(error),
                };
                outcome.actions.push(Action::Steer {
                    turn_id: target_turn_id,
                    input: SteerInput {
                        text: turn.user_message.text.clone(),
                        attachments: turn.user_message.attachments.clone(),
                        resolved_attachments,
                    },
                });
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::SteerActive,
                    queue_held: thread.queue_held,
                })?;
            }
            dispatch_policy::DispatchDecision::StageForReady { target_turn_id } => {
                sqlx::query(
                    "UPDATE proj_turns SET queue_position = NULL, steer_when_ready_turn_id = ? \
                     WHERE turn_id = ?",
                )
                .bind(&target_turn_id)
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated {
                        turn: promoted.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::StageForReady,
                    queue_held: thread.queue_held,
                })?;
            }
            dispatch_policy::DispatchDecision::RestartActive { target_turn_id } => {
                sqlx::query(
                    "UPDATE proj_turns SET status = 'cancelled', finished_at = ? \
                     WHERE turn_id = ? AND status IN ('preparing', 'running', 'waiting_approval')",
                )
                .bind(now)
                .bind(&target_turn_id)
                .execute(&mut **transaction)
                .await?;
                if let Some(cancelled) = load_turn(transaction, &target_turn_id).await? {
                    outcome
                        .events
                        .push(("turn_updated", ServerEvent::TurnUpdated { turn: cancelled }));
                }
                sqlx::query(
                    "UPDATE proj_turns SET status = 'preparing', queue_position = NULL, \
                     steer_when_ready_turn_id = NULL WHERE turn_id = ?",
                )
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', provider = ?, model = ?, \
                     reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&turn.provider)
                .bind(&turn.model)
                .bind(&turn.reasoning_effort)
                .bind(now)
                .bind(thread_id)
                .execute(&mut **transaction)
                .await?;
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                let mut thread_after = thread.clone();
                thread_after.status = ThreadStatus::Preparing;
                thread_after.provider = turn.provider.clone();
                thread_after.model = turn.model.clone();
                thread_after.reasoning_effort = turn.reasoning_effort.clone();
                thread_after.updated_at = now;
                let cwd = thread_cwd(transaction, &thread_after).await?;
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted {
                        turn: promoted.clone(),
                    },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                outcome.actions.push(Action::Cancel {
                    turn_id: target_turn_id,
                });
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(promoted.clone()),
                    cwd,
                    handoff: None,
                });
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::RestartActive,
                    queue_held: thread.queue_held,
                })?;
            }
            dispatch_policy::DispatchDecision::StartImmediately => {
                sqlx::query(
                    "UPDATE proj_turns SET status = 'preparing', queue_position = NULL, \
                     steer_when_ready_turn_id = NULL WHERE turn_id = ?",
                )
                .bind(turn_id)
                .execute(&mut **transaction)
                .await?;
                sqlx::query(
                    "UPDATE proj_threads SET status = 'preparing', queue_held = 0, provider = ?, \
                     model = ?, reasoning_effort = ?, updated_at = ? WHERE thread_id = ?",
                )
                .bind(&turn.provider)
                .bind(&turn.model)
                .bind(&turn.reasoning_effort)
                .bind(now)
                .bind(thread_id)
                .execute(&mut **transaction)
                .await?;
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                let mut thread_after = thread.clone();
                thread_after.status = ThreadStatus::Preparing;
                thread_after.queue_held = false;
                thread_after.provider = turn.provider.clone();
                thread_after.model = turn.model.clone();
                thread_after.reasoning_effort = turn.reasoning_effort.clone();
                thread_after.updated_at = now;
                let cwd = thread_cwd(transaction, &thread_after).await?;
                outcome.events.push((
                    "turn_started",
                    ServerEvent::TurnStarted {
                        turn: promoted.clone(),
                    },
                ));
                outcome.events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, false).await?);
                outcome.actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(promoted.clone()),
                    cwd,
                    handoff: None,
                });
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::StartImmediately,
                    queue_held: false,
                })?;
            }
            dispatch_policy::DispatchDecision::QueueAfterActive => {
                compact_ordinary_queue(transaction, thread_id).await?;
                let promoted = load_turn(transaction, turn_id)
                    .await?
                    .ok_or_else(|| CoreError::InvalidState("promoted turn vanished".to_owned()))?;
                outcome.events.push((
                    "turn_updated",
                    ServerEvent::TurnUpdated {
                        turn: promoted.clone(),
                    },
                ));
                outcome
                    .events
                    .push(queue_changed_event(transaction, thread_id, thread.queue_held).await?);
                outcome.data = serde_json::to_value(PromoteToSteerResult {
                    turn: promoted,
                    dispatch: PromoteDispatchOutcome::QueueAfterActive,
                    queue_held: thread.queue_held,
                })?;
            }
        }
        Ok(outcome)
    }

    /// Merge an isolated worktree into a target branch after every lifecycle guard passed.
    async fn plan_workspace_merge(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        merge_target_branch: Option<String>,
        _now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("workspace `{workspace_id}` does not exist"),
            ));
        };
        if workspace.project_id != project_id {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                "workspace does not belong to the requested project",
            ));
        }
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be merged",
            ));
        }
        let Some(main_workspace_id) = main_workspace_id(transaction, project_id).await? else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "the project has no main workspace to validate",
            ));
        };
        if turns_busy(transaction, &[workspace_id, &main_workspace_id]).await? {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a merge requires the source and main workspaces to have no active or queued turns",
            ));
        }
        let target_branch = merge_target_branch
            .or_else(|| workspace.base_branch.clone())
            .ok_or_else(|| CoreError::InvalidState("merge target branch is missing".to_owned()));
        let target_branch = match target_branch {
            Ok(branch) => branch,
            Err(_) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::NotFound,
                    "the workspace has no base branch to merge into",
                ));
            }
        };
        if !valid_branch_name(&target_branch) {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                format!("`{target_branch}` is not a valid branch name"),
            ));
        }

        let outcome = self
            .ports
            .git
            .merge_worktree(crate::ports::WorktreeMergeRequest {
                project_id: project_id.to_owned(),
                worktree_path: PathBuf::from(&workspace.worktree_path),
                merge_target_branch: target_branch.clone(),
            })
            .await;
        let merged = match outcome {
            Ok(merged) => merged,
            Err(error) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    error.code,
                    error.message,
                ));
            }
        };
        let result = WorkspaceMergeResult {
            workspace: workspace.clone(),
            target_branch,
            merged_commit_sha: merged.merged_commit_sha,
        };
        let mut outcome = Outcome::accepted(workspace_id);
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: workspace.clone(),
            },
        });
        outcome.data = serde_json::to_value(result)?;
        // Merging moves the branch a pull request tracks, so the transaction that records the merge
        // also refreshes the stack of the thread that owns the source checkout.
        let owner_thread: Option<String> = sqlx::query_scalar(
            "SELECT thread_id FROM proj_threads WHERE workspace_id = ? \
             ORDER BY updated_at, thread_id LIMIT 1",
        )
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
        if let Some(thread_id) = owner_thread {
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "sync_pr",
                    Some(&format!("thread:{thread_id}")),
                    json!({ "thread_id": thread_id }),
                    PR_SYNC_RETRIES,
                )
                .await?;
        }
        Ok(outcome)
    }

    /// Release an isolated worktree after it has no live work.
    async fn plan_workspace_clean(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        force: bool,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("workspace `{workspace_id}` does not exist"),
            ));
        };
        if workspace.project_id != project_id {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                "workspace does not belong to the requested project",
            ));
        }
        if workspace.kind != WorkspaceKind::Worktree || workspace.status != WorkspaceStatus::Active
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "only an active isolated worktree can be cleaned",
            ));
        }
        if turns_busy(transaction, &[workspace_id]).await? {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "a workspace with active or queued turns cannot be cleaned",
            ));
        }
        match self.ports.quick_action.has_running_pty(workspace_id).await {
            Ok(true) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::InvalidState,
                    "a workspace with a running terminal session cannot be cleaned",
                ));
            }
            Ok(false) => {}
            Err(error) => {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    error.code,
                    error.message,
                ));
            }
        }

        if let Err(error) = self
            .ports
            .git
            .remove_worktree(project_id, Path::new(&workspace.worktree_path), force)
            .await
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                error.code,
                error.message,
            ));
        }

        sqlx::query(
            "UPDATE proj_workspaces SET status = 'cleaned', updated_at = ? \
                     WHERE workspace_id = ?",
        )
        .bind(now)
        .bind(workspace_id)
        .execute(&mut **transaction)
        .await?;
        let mut cleaned = workspace.clone();
        cleaned.status = WorkspaceStatus::Cleaned;
        cleaned.updated_at = now;

        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals \
             WHERE workspace_id = ? AND status = 'pending' ORDER BY created_at, approval_id"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(workspace_id)
            .fetch_all(&mut **transaction)
            .await?;
        let mut cancelled_approval_ids = Vec::with_capacity(rows.len());
        let mut cancelled_events = Vec::with_capacity(rows.len());
        for row in &rows {
            let mut approval = action_approval_from_row(row)?;
            sqlx::query(
                "UPDATE proj_action_approvals SET status = 'cancelled', resolved_at = ? \
                 WHERE approval_id = ? AND status = 'pending'",
            )
            .bind(now)
            .bind(&approval.approval_id)
            .execute(&mut **transaction)
            .await?;
            approval.status = braid_protocol::domain::ActionApprovalStatus::Cancelled;
            approval.resolved_at = Some(now);
            cancelled_approval_ids.push(approval.approval_id.clone());
            cancelled_events.push(action_approval_to_wire(&approval)?);
        }

        let mut outcome = Outcome::accepted(workspace_id);
        outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event: ServerEvent::WorkspaceUpdated {
                workspace: cleaned.clone(),
            },
        });
        for approval in cancelled_events {
            outcome.notices.push(WorkspaceNotice {
                workspace_id: workspace_id.to_owned(),
                event: ServerEvent::ActionApprovalResolved {
                    approval,
                    workspace_id: workspace_id.to_owned(),
                    pty_session_id: None,
                },
            });
        }
        outcome.actions.push(Action::UnwatchWorkspace {
            workspace_id: workspace_id.to_owned(),
        });
        outcome.actions.push(Action::PurgeExitedSessions {
            workspace_id: workspace_id.to_owned(),
        });
        outcome.data = serde_json::to_value(WorkspaceCleanResult {
            workspace: cleaned,
            cancelled_approval_ids,
        })?;
        Ok(outcome)
    }

    /// Guard a restore, align the worktree and soft-roll back the conversation.
    ///
    /// Every pre-flight check runs before the first disk, database or provider mutation, and an
    /// unconfirmed request returns the affected skipped paths with no side effect at all. A file
    /// restore first captures a hidden `pre_rollback` snapshot so the operation stays undoable even
    /// after the worktree has moved on.
    #[allow(clippy::too_many_arguments)]
    async fn plan_checkpoint_restore(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        target_turn_id: &str,
        restore_mode: RestoreMode,
        checkpoint_id: Option<String>,
        confirm_skipped_files: bool,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        let Some(target) = load_turn(transaction, target_turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{target_turn_id}` does not exist"),
            ));
        };
        if target.thread_id != thread_id {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("turn `{target_turn_id}` does not belong to thread `{thread_id}`"),
            ));
        }
        if !is_terminal(target.status) || target.rolled_back_at.is_some() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "only a terminal turn that was not rolled back can be restored",
            ));
        }

        let mut pre_rollback_checkpoint_id = None;
        let mut rollback_marker = uuid::Uuid::now_v7().to_string();
        if restore_mode == RestoreMode::FilesAndConversation {
            // A named checkpoint is validated before the workspace guard so a caller naming an
            // absent or foreign snapshot gets that exact classification; the implicit baseline is
            // resolved only after the workspace is known to permit file restoration.
            let explicit = match checkpoint_id.as_deref() {
                Some(id) => {
                    let Some(row) = self.storage.get_checkpoint(id).await? else {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("checkpoint `{id}` does not exist"),
                        ));
                    };
                    if row.thread_id != thread_id
                        || row.turn_id != target_turn_id
                        || row.kind != CheckpointKind::Turn
                        || target.checkpoint_id.as_deref() != Some(id)
                    {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            "the named checkpoint is not the target turn's own baseline",
                        ));
                    }
                    Some(row)
                }
                None => None,
            };
            let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::RestoreBlocked,
                    "file restoration requires an active isolated worktree",
                ));
            };
            if workspace.kind != WorkspaceKind::Worktree
                || workspace.status != WorkspaceStatus::Active
                || thread_count_for_workspace(transaction, &workspace.workspace_id).await? != 1
            {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::RestoreBlocked,
                    "file restoration requires an active, exclusively owned worktree",
                ));
            }

            if thread_has_active_turns(transaction, thread_id).await? {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a thread with an active or queued turn cannot be rolled back",
                ));
            }

            let resolved = match explicit {
                Some(row) => row,
                None => {
                    let Some(id) = target.checkpoint_id.as_deref() else {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("turn `{target_turn_id}` has no checkpoint to restore"),
                        ));
                    };
                    let Some(row) = self.storage.get_checkpoint(id).await? else {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::NotFound,
                            format!("checkpoint `{id}` does not exist"),
                        ));
                    };
                    if row.kind != CheckpointKind::Turn {
                        return Ok(Outcome::rejected_with(
                            thread_id,
                            ErrorCode::ValidationFailed,
                            "a hidden pre-rollback checkpoint cannot be restored directly",
                        ));
                    }
                    row
                }
            };

            let affected =
                skipped_paths_for_restore(transaction, thread_id, target.ordinal).await?;
            if !confirm_skipped_files && !affected.is_empty() {
                return confirmation_outcome(thread_id, affected);
            }

            let pre_id = uuid::Uuid::now_v7().to_string();
            let repository_root = project_root(transaction, &thread.project_id).await?;
            let snapshot = match self
                .ports
                .git
                .create_checkpoint(CheckpointRequest {
                    project_id: thread.project_id.clone(),
                    thread_id: thread_id.to_owned(),
                    checkpoint_id: pre_id.clone(),
                    worktree_path: workspace.worktree_path.clone().into(),
                    kind: CheckpointKind::PreRollback,
                    max_file_bytes: self.checkpoint_max_file_bytes,
                    max_untracked: self.checkpoint_max_untracked,
                })
                .await
            {
                Ok(snapshot) => snapshot,
                Err(error) => return Ok(port_rejection(thread_id, error)),
            };
            let restore = self
                .ports
                .git
                .restore_checkpoint(CheckpointRestoreRequest {
                    project_id: thread.project_id.clone(),
                    worktree_path: workspace.worktree_path.clone().into(),
                    commit_sha: resolved.commit_sha.clone(),
                    confirm_skipped_files,
                    skipped_files: affected.clone(),
                    max_file_bytes: self.checkpoint_max_file_bytes,
                })
                .await;
            let restore = match restore {
                Ok(outcome) => outcome,
                Err(error) => {
                    let _ = self
                        .ports
                        .git
                        .delete_checkpoint(CheckpointDeletion {
                            project_id: thread.project_id.clone(),
                            git_ref: snapshot.git_ref.clone(),
                            repository_root: repository_root.clone(),
                        })
                        .await;
                    return Ok(port_rejection(thread_id, error));
                }
            };
            if restore.requires_confirmation && !confirm_skipped_files {
                let _ = self
                    .ports
                    .git
                    .delete_checkpoint(CheckpointDeletion {
                        project_id: thread.project_id.clone(),
                        git_ref: snapshot.git_ref.clone(),
                        repository_root,
                    })
                    .await;
                return confirmation_outcome(thread_id, restore.affected_skipped_files);
            }

            let captured_max = max_turn_ordinal(transaction, thread_id).await?;
            sqlx::query(
                "INSERT INTO checkpoints \
                 (checkpoint_id, thread_id, turn_id, kind, git_ref, commit_sha, \
                  skipped_files_json, created_at, captured_max_turn_ordinal) \
                 VALUES (?, ?, ?, 'pre_rollback', ?, ?, ?, ?, ?)",
            )
            .bind(&pre_id)
            .bind(thread_id)
            .bind(target_turn_id)
            .bind(&snapshot.git_ref)
            .bind(&snapshot.commit_sha)
            .bind(serde_json::to_string(&snapshot.skipped_files)?)
            .bind(now)
            .bind(captured_max)
            .execute(&mut **transaction)
            .await?;
            pre_rollback_checkpoint_id = Some(pre_id.clone());
            rollback_marker = pre_id;
        } else {
            // A workspace that can no longer dispatch turns freezes its queue, so a conversation
            // rollback there cannot race a turn that is about to start; an active workspace still
            // rejects an active or queued turn outright.
            let active_workspace = load_workspace(transaction, &thread.workspace_id)
                .await?
                .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active);
            if active_workspace && thread_has_active_turns(transaction, thread_id).await? {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::InvalidState,
                    "a thread with an active or queued turn cannot be rolled back",
                ));
            }
            if checkpoint_id.is_some() {
                return Ok(Outcome::rejected_with(
                    thread_id,
                    ErrorCode::ValidationFailed,
                    "a conversation-only restore may not name a checkpoint",
                ));
            }
        }

        let turns = list_turns(transaction, thread_id).await?;
        let mut rolled_back = Vec::new();
        for mut turn in turns {
            if turn.ordinal <= target.ordinal
                || turn.rolled_back_at.is_some()
                || !is_terminal(turn.status)
            {
                continue;
            }
            sqlx::query(
                "UPDATE proj_turns SET rolled_back_at = ?, rolled_back_by_checkpoint_id = ? \
                 WHERE turn_id = ?",
            )
            .bind(now)
            .bind(&rollback_marker)
            .bind(&turn.turn_id)
            .execute(&mut **transaction)
            .await?;
            turn.rolled_back_at = Some(now);
            turn.rolled_back_by_checkpoint_id = Some(rollback_marker.clone());
            rolled_back.push(turn);
        }
        let rolled_back_turn_ids: Vec<String> = rolled_back
            .iter()
            .map(|turn| turn.turn_id.clone())
            .collect();

        // A provider switch leaves the session holding only the turns it ran, so a rollback
        // rewinds the newly rolled-back terminal turns of the current provider alone.
        let current_provider_turns = rolled_back
            .iter()
            .filter(|turn| turn.provider == thread.provider)
            .count() as u64;

        let had_session = thread.provider_session_id.is_some();
        let mut warning = None;
        if let Some(session) = thread.provider_session_id.clone()
            && !rolled_back_turn_ids.is_empty()
        {
            match self.providers.get(&thread.provider) {
                Some(provider) => {
                    if current_provider_turns > 0 {
                        match provider.rewind(&session, current_provider_turns).await {
                            Ok(()) => {}
                            Err(AdapterError::Unsupported(_)) => {
                                clear_provider_session(transaction, thread_id, now).await?;
                                thread.provider_session_id = None;
                            }
                            Err(error) => {
                                let _ = provider.close_session(&session).await;
                                clear_provider_session(transaction, thread_id, now).await?;
                                thread.provider_session_id = None;
                                warning = Some(Activity {
                                    activity_id: uuid::Uuid::now_v7().to_string(),
                                    thread_id: thread_id.to_owned(),
                                    turn_id: None,
                                    kind: ActivityKind::System,
                                    summary:
                                        "rewinding the provider session failed; the session was reset"
                                            .to_owned(),
                                    payload: json!({
                                        "provider": thread.provider,
                                        "error": error.to_string(),
                                    }),
                                    created_at: now,
                                });
                            }
                        }
                    }
                }
                None => {
                    clear_provider_session(transaction, thread_id, now).await?;
                    thread.provider_session_id = None;
                }
            }
        }

        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "checkpoint_restored",
            ServerEvent::CheckpointRestored {
                thread_id: thread_id.to_owned(),
                restore_mode,
                rolled_back_turn_ids: rolled_back_turn_ids.clone(),
                restored_turn_ids: Vec::new(),
            },
        )];
        for turn in &rolled_back {
            events.push((
                "turn_updated",
                ServerEvent::TurnUpdated { turn: turn.clone() },
            ));
        }
        if had_session && thread.provider_session_id.is_none() {
            thread.updated_at = now;
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread.clone(),
                },
            ));
        }
        if let Some(activity) = warning {
            events.push(("activity", ServerEvent::Activity { activity }));
        }

        let mut outcome = Outcome::accepted(thread_id);
        outcome.events = events;
        outcome.data = serde_json::to_value(CheckpointRestoreResult {
            confirmation_required: false,
            affected_skipped_files: Vec::new(),
            pre_rollback_checkpoint_id,
            rolled_back_turn_ids,
        })?;
        Ok(outcome)
    }

    /// Undo the latest file rollback of a thread, restoring its hidden baseline.
    async fn plan_checkpoint_undo(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let Some(mut thread) = load_thread(transaction, thread_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::NotFound,
                format!("thread `{thread_id}` does not exist"),
            ));
        };
        if thread_has_active_turns(transaction, thread_id).await? {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "a thread with an active or queued turn cannot be rolled back",
            ));
        }
        let sql = format!(
            "SELECT {CHECKPOINT_COLUMNS} FROM checkpoints \
             WHERE thread_id = ? AND kind = 'pre_rollback' ORDER BY rowid DESC LIMIT 1"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(thread_id)
            .fetch_optional(&mut **transaction)
            .await?;
        let Some(pre_rollback) = row.as_ref().map(checkpoint_from_row).transpose()? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the thread has no rollback to undo",
            ));
        };
        let Some(anchor) = load_turn(transaction, &pre_rollback.turn_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the rollback anchor turn no longer exists",
            ));
        };
        if anchor.rolled_back_at.is_some() {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the rollback anchor has already been rolled back",
            ));
        }
        let captured_max = pre_rollback
            .captured_max_turn_ordinal
            .unwrap_or(anchor.ordinal);
        let turns = list_turns(transaction, thread_id).await?;
        if turns.iter().any(|turn| {
            turn.ordinal > captured_max
                || (turn.ordinal > anchor.ordinal && turn.rolled_back_at.is_none())
        }) {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::InvalidState,
                "the conversation moved past the rollback and cannot be undone",
            ));
        }

        let Some(workspace) = load_workspace(transaction, &thread.workspace_id).await? else {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::RestoreBlocked,
                "undoing a file rollback requires an active isolated worktree",
            ));
        };
        if workspace.kind != WorkspaceKind::Worktree
            || workspace.status != WorkspaceStatus::Active
            || thread_count_for_workspace(transaction, &workspace.workspace_id).await? != 1
        {
            return Ok(Outcome::rejected_with(
                thread_id,
                ErrorCode::RestoreBlocked,
                "undoing a file rollback requires an active, exclusively owned worktree",
            ));
        }

        let repository_root = project_root(transaction, &thread.project_id).await?;
        let pre_rollback_skipped: Vec<String> =
            serde_json::from_str(&pre_rollback.skipped_files_json).unwrap_or_default();
        if let Err(error) = self
            .ports
            .git
            .restore_checkpoint(CheckpointRestoreRequest {
                project_id: thread.project_id.clone(),
                worktree_path: workspace.worktree_path.clone().into(),
                commit_sha: pre_rollback.commit_sha.clone(),
                confirm_skipped_files: true,
                skipped_files: pre_rollback_skipped,
                max_file_bytes: self.checkpoint_max_file_bytes,
            })
            .await
        {
            return Ok(port_rejection(thread_id, error));
        }

        let restored_ids: Vec<String> = sqlx::query_scalar(
            "SELECT turn_id FROM proj_turns WHERE thread_id = ? AND rolled_back_by_checkpoint_id = ? \
             ORDER BY ordinal",
        )
        .bind(thread_id)
        .bind(&pre_rollback.checkpoint_id)
        .fetch_all(&mut **transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_turns SET rolled_back_at = NULL, rolled_back_by_checkpoint_id = NULL \
             WHERE thread_id = ? AND rolled_back_by_checkpoint_id = ?",
        )
        .bind(thread_id)
        .bind(&pre_rollback.checkpoint_id)
        .execute(&mut **transaction)
        .await?;
        if let Some(session) = thread.provider_session_id.clone() {
            if let Some(provider) = self.providers.get(&thread.provider) {
                let _ = provider.close_session(&session).await;
            }
            clear_provider_session(transaction, thread_id, now).await?;
            thread.provider_session_id = None;
        }
        thread.updated_at = now;

        let mut events: Vec<(&'static str, ServerEvent)> = vec![(
            "checkpoint_restored",
            ServerEvent::CheckpointRestored {
                thread_id: thread_id.to_owned(),
                restore_mode: RestoreMode::FilesAndConversation,
                rolled_back_turn_ids: Vec::new(),
                restored_turn_ids: restored_ids.clone(),
            },
        )];
        // The conversation and file state are already restored, so the consumed reference is a
        // best-effort cleanup: a Git failure surfaces as a warning instead of rejecting a result
        // whose effects are committed.
        if let Err(error) = self
            .ports
            .git
            .delete_checkpoint(CheckpointDeletion {
                project_id: thread.project_id.clone(),
                git_ref: pre_rollback.git_ref.clone(),
                repository_root,
            })
            .await
        {
            events.push((
                "activity",
                ServerEvent::Activity {
                    activity: Activity {
                        activity_id: uuid::Uuid::now_v7().to_string(),
                        thread_id: thread_id.to_owned(),
                        turn_id: None,
                        kind: ActivityKind::System,
                        summary: "the restored checkpoint reference could not be deleted"
                            .to_owned(),
                        payload: json!({
                            "checkpoint_id": pre_rollback.checkpoint_id,
                            "error": error.to_string(),
                        }),
                        created_at: now,
                    },
                },
            ));
        }
        sqlx::query("UPDATE proj_turns SET checkpoint_id = NULL WHERE checkpoint_id = ?")
            .bind(&pre_rollback.checkpoint_id)
            .execute(&mut **transaction)
            .await?;
        sqlx::query("DELETE FROM checkpoints WHERE checkpoint_id = ?")
            .bind(&pre_rollback.checkpoint_id)
            .execute(&mut **transaction)
            .await?;

        let mut restored_turns = Vec::new();
        for turn_id in &restored_ids {
            if let Some(turn) = load_turn(transaction, turn_id).await? {
                restored_turns.push(turn);
            }
        }
        for turn in restored_turns {
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
        events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
        ));

        let mut outcome = Outcome::accepted(thread_id);
        outcome.events = events;
        outcome.data = serde_json::to_value(CheckpointUndoResult {
            thread_id: thread_id.to_owned(),
            restored_pre_rollback_checkpoint_id: pre_rollback.checkpoint_id,
            restored_turn_ids: restored_ids,
        })?;
        Ok(outcome)
    }

    /// Validate a Quick Action request against its workspace and either run or request approval.
    ///
    /// Every guard runs before the terminal engine or the trust store is consulted, and a file that
    /// cannot be parsed or an action whose `cwd` left the workspace is refused without ever creating
    /// a pending approval.
    async fn plan_quick_action_run(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        project_id: &str,
        workspace_id: &str,
        thread_id: Option<&str>,
        action_id: &str,
    ) -> Result<Outcome, CoreError> {
        let Some(workspace) = load_workspace(transaction, workspace_id).await? else {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("workspace `{workspace_id}` does not exist"),
            ));
        };
        if workspace.project_id != project_id {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                "workspace does not belong to the requested project",
            ));
        }
        if workspace.status != WorkspaceStatus::Active {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::InvalidState,
                "Quick Actions can only run on an active workspace",
            ));
        }
        if let Some(thread_id) = thread_id {
            let Some(thread) = load_thread(transaction, thread_id).await? else {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::NotFound,
                    format!("thread `{thread_id}` does not exist"),
                ));
            };
            if thread.workspace_id != workspace_id || thread.project_id != project_id {
                return Ok(Outcome::rejected_with(
                    workspace_id,
                    ErrorCode::ValidationFailed,
                    "thread does not belong to the requested workspace",
                ));
            }
        }

        let root = Path::new(&workspace.worktree_path);
        let config = parse_workspace_config(&workspace_config_path(root));
        if config.parse_failed {
            let message = config
                .warnings
                .first()
                .map(|warning| warning.message.clone())
                .unwrap_or_else(|| "workspace config is not valid".to_owned());
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                message,
            ));
        }
        // An action dropped because of its `cwd` is a refusal, not an unknown identifier.
        if let Some(warning) = config
            .warnings
            .iter()
            .find(|warning| warning.action_id == action_id)
        {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::ValidationFailed,
                warning.message.clone(),
            ));
        }
        let commands: Vec<QuickActionCommand> = config
            .actions
            .iter()
            .filter(|command| command.action_id == action_id)
            .cloned()
            .collect();
        if commands.is_empty() {
            return Ok(Outcome::rejected_with(
                workspace_id,
                ErrorCode::NotFound,
                format!("action `{action_id}` is not declared"),
            ));
        }

        let project_root: String =
            sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
                .bind(project_id)
                .fetch_optional(&mut **transaction)
                .await?
                .unwrap_or_default();
        let command_sha256 = canonical_sha256(action_id, &commands);
        let trusted = matches!(
            self.trust
                .status(Path::new(&project_root), action_id, &command_sha256),
            Ok(QuickActionTrustStatus::Trusted)
        );

        let outcome_thread = thread_id.unwrap_or(workspace_id);
        let mut outcome = Outcome::accepted(outcome_thread);
        if trusted {
            let request = QuickActionSpawnRequest {
                workspace_id: workspace_id.to_owned(),
                worktree_path: root.to_path_buf(),
                action_id: action_id.to_owned(),
                commands,
            };
            match self.ports.quick_action.spawn_action(request).await {
                Ok(pty_session_id) => {
                    push_action_event(
                        &mut outcome,
                        thread_id,
                        workspace_id,
                        "quick_actions_updated",
                        ServerEvent::QuickActionsUpdated {
                            workspace_id: workspace_id.to_owned(),
                        },
                    );
                    outcome.data = serde_json::to_value(QuickActionRunResult::Started {
                        workspace_id: workspace_id.to_owned(),
                        action_id: action_id.to_owned(),
                        pty_session_id,
                    })?;
                }
                Err(error) => {
                    return Ok(Outcome::rejected_with(
                        outcome_thread,
                        error.code,
                        error.message,
                    ));
                }
            }
            return Ok(outcome);
        }

        let record = ActionApprovalRecord {
            approval_id: uuid::Uuid::now_v7().to_string(),
            project_id: project_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            thread_id: thread_id.map(str::to_owned),
            action_id: action_id.to_owned(),
            canonical_commands_json: serde_json::to_string(&commands)?,
            command_sha256,
            status: ActionApprovalStatus::Pending,
            outcome: None,
            created_at: crate::now_ms(),
            resolved_at: None,
        };
        insert_action_approval(transaction, &record).await?;
        let approval = action_approval_to_wire(&record)?;
        outcome.data = serde_json::to_value(QuickActionRunResult::ApprovalRequired {
            workspace_id: workspace_id.to_owned(),
            approval: approval.clone(),
        })?;
        push_action_event(
            &mut outcome,
            thread_id,
            workspace_id,
            "action_approval_requested",
            ServerEvent::ActionApprovalRequested {
                approval,
                workspace_id: workspace_id.to_owned(),
                pty_session_id: None,
            },
        );
        Ok(outcome)
    }

    /// Resolve one persisted Quick Action approval.
    ///
    /// The order is fixed: a missing row, an already resolved row, a denial, the workspace and
    /// `cwd` guards, the spawn and only then the trust store and the approval row. A failure at any
    /// point before the spawn therefore leaves the approval `pending` with no terminal and no trust
    /// record, and `allow_once` never writes the trust store at all.
    async fn plan_action_approval_respond(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        approval_id: &str,
        decision: ActionApprovalOutcome,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let sql = format!(
            "SELECT {ACTION_APPROVAL_COLUMNS} FROM proj_action_approvals WHERE approval_id = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(approval_id)
            .fetch_optional(&mut **transaction)
            .await?;
        let Some(row) = row else {
            return Ok(Outcome::rejected_with(
                "",
                ErrorCode::NotFound,
                format!("approval `{approval_id}` does not exist"),
            ));
        };
        let approval = action_approval_from_row(&row)?;
        let thread_id = approval.thread_id.clone();
        let outcome_thread = thread_id
            .clone()
            .unwrap_or_else(|| approval.workspace_id.clone());
        if approval.status != ActionApprovalStatus::Pending {
            return Ok(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::ApprovalAlreadyResolved,
                "the approval is no longer pending",
            ));
        }

        match decision {
            ActionApprovalOutcome::Denied => {
                let mut resolved = approval.clone();
                resolved.status = ActionApprovalStatus::Denied;
                resolved.outcome = Some(ActionApprovalOutcome::Denied);
                resolved.resolved_at = Some(now);
                update_action_approval(transaction, &resolved).await?;
                let wire = action_approval_to_wire(&resolved)?;
                let mut outcome = Outcome::accepted(outcome_thread);
                outcome.data = serde_json::to_value(ActionApprovalRespondResult {
                    approval: wire.clone(),
                    workspace_id: approval.workspace_id.clone(),
                    pty_session_id: None,
                })?;
                push_action_event(
                    &mut outcome,
                    thread_id.as_deref(),
                    &approval.workspace_id,
                    "action_approval_resolved",
                    ServerEvent::ActionApprovalResolved {
                        approval: wire,
                        workspace_id: approval.workspace_id.clone(),
                        pty_session_id: None,
                    },
                );
                Ok(outcome)
            }
            ActionApprovalOutcome::AllowOnce | ActionApprovalOutcome::TrustAlways => {
                let Some(workspace) = load_workspace(transaction, &approval.workspace_id).await?
                else {
                    return Ok(Outcome::rejected_with(
                        outcome_thread,
                        ErrorCode::NotFound,
                        format!("workspace `{}` does not exist", approval.workspace_id),
                    ));
                };
                if workspace.status != WorkspaceStatus::Active {
                    return Ok(Outcome::rejected_with(
                        outcome_thread,
                        ErrorCode::InvalidState,
                        "the approval's workspace is no longer active",
                    ));
                }
                let root = Path::new(&workspace.worktree_path);
                let commands: Vec<QuickActionCommand> =
                    serde_json::from_str(&approval.canonical_commands_json)?;
                // The snapshot is replayed exactly as approved, even when the config file changed;
                // only the symlink/escape guard is re-evaluated so a swapped directory still fails.
                for command in &commands {
                    if let Err(warning) = validate_action_cwd(root, &command.cwd) {
                        return Ok(Outcome::rejected_with(
                            outcome_thread,
                            ErrorCode::ValidationFailed,
                            warning.message,
                        ));
                    }
                }

                let request = QuickActionSpawnRequest {
                    workspace_id: workspace.workspace_id.clone(),
                    worktree_path: root.to_path_buf(),
                    action_id: approval.action_id.clone(),
                    commands,
                };
                let pty_session_id = match self.ports.quick_action.spawn_action(request).await {
                    Ok(session_id) => session_id,
                    Err(error) => {
                        return Ok(Outcome::rejected_with(
                            outcome_thread,
                            error.code,
                            error.message,
                        ));
                    }
                };

                let mut resolved = approval.clone();
                if decision == ActionApprovalOutcome::TrustAlways {
                    let project_root: String = sqlx::query_scalar(
                        "SELECT root_path FROM proj_projects WHERE project_id = ?",
                    )
                    .bind(&approval.project_id)
                    .fetch_optional(&mut **transaction)
                    .await?
                    .unwrap_or_default();
                    if let Err(error) = self.trust.trust(
                        Path::new(&project_root),
                        &approval.action_id,
                        &approval.command_sha256,
                    ) {
                        // The terminal was already started for this approval, so a failed trust
                        // write tears it down instead of leaving an untracked session running.
                        let _ = self.ports.quick_action.close_session(&pty_session_id).await;
                        return Ok(Outcome::rejected_with(
                            outcome_thread,
                            ErrorCode::Internal,
                            format!("the trust store could not be written: {error}"),
                        ));
                    }
                    resolved.status = ActionApprovalStatus::TrustedAlways;
                } else {
                    resolved.status = ActionApprovalStatus::AllowedOnce;
                }
                resolved.outcome = Some(decision);
                resolved.resolved_at = Some(now);
                update_action_approval(transaction, &resolved).await?;

                let wire = action_approval_to_wire(&resolved)?;
                let mut outcome = Outcome::accepted(outcome_thread);
                outcome.data = serde_json::to_value(ActionApprovalRespondResult {
                    approval: wire.clone(),
                    workspace_id: workspace.workspace_id.clone(),
                    pty_session_id: Some(pty_session_id.clone()),
                })?;
                push_action_event(
                    &mut outcome,
                    thread_id.as_deref(),
                    &workspace.workspace_id,
                    "action_approval_resolved",
                    ServerEvent::ActionApprovalResolved {
                        approval: wire,
                        workspace_id: workspace.workspace_id.clone(),
                        pty_session_id: Some(pty_session_id),
                    },
                );
                Ok(outcome)
            }
            ActionApprovalOutcome::Unknown => Ok(Outcome::rejected_with(
                outcome_thread,
                ErrorCode::ValidationFailed,
                "unknown approval outcome",
            )),
        }
    }

    async fn handle_agent(
        &self,
        turn_id: String,
        event: NormalizedAgentEvent,
    ) -> Result<(), CoreError> {
        let Some(turn) = self.storage.get_turn(&turn_id).await? else {
            return Ok(());
        };
        if matches!(turn.status, TurnStatus::Cancelled | TurnStatus::Interrupted) {
            return Ok(());
        }
        let thread_id = turn.thread_id.clone();
        let now = crate::now_ms();
        match event {
            NormalizedAgentEvent::TurnStarted {
                provider_session_id,
            } => {
                self.agent_turn_started(turn, provider_session_id, now)
                    .await
            }
            NormalizedAgentEvent::TextDelta { text } => {
                self.push_delta(&thread_id, &text, false, now).await
            }
            NormalizedAgentEvent::ReasoningDelta { text } => {
                self.push_delta(&thread_id, &text, true, now).await
            }
            NormalizedAgentEvent::ToolStarted {
                tool_call_id,
                name,
                input,
            } => {
                self.agent_tool_started(&thread_id, &turn_id, tool_call_id, name, input, now)
                    .await
            }
            NormalizedAgentEvent::ToolInput {
                tool_call_id,
                input,
            } => {
                self.agent_tool_input(&thread_id, &turn_id, tool_call_id, input, now)
                    .await
            }
            NormalizedAgentEvent::ToolOutput {
                tool_call_id,
                chunk,
            } => {
                self.agent_tool_output(&thread_id, tool_call_id, chunk, now)
                    .await
            }
            NormalizedAgentEvent::ToolCompleted {
                tool_call_id,
                status,
                output_preview,
                exit_code,
                metadata,
            } => {
                let completion = ToolCompletion {
                    status,
                    output_preview,
                    exit_code,
                    metadata,
                };
                self.agent_tool_completed(&thread_id, &turn_id, tool_call_id, completion, now)
                    .await
            }
            NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind,
                request,
            } => {
                self.agent_approval_requested(&thread_id, &turn_id, request_id, kind, request, now)
                    .await
            }
            NormalizedAgentEvent::SubagentStarted {
                subagent_id,
                parent_tool_call_id,
                title,
                prompt,
                capabilities,
            } => {
                self.agent_subagent_started(
                    &turn,
                    subagent_id,
                    parent_tool_call_id,
                    title,
                    prompt,
                    capabilities,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::SubagentProgress {
                subagent_id,
                progress,
            } => {
                self.agent_subagent_progress(&subagent_id, progress, now)
                    .await
            }
            NormalizedAgentEvent::SubagentItem {
                subagent_id,
                kind,
                text,
                blob_sha256,
            } => {
                self.agent_subagent_item(&thread_id, &subagent_id, kind, text, blob_sha256, now)
                    .await
            }
            NormalizedAgentEvent::SubagentCompleted {
                subagent_id,
                status,
                result_preview,
                error_code,
            } => {
                self.agent_subagent_completed(&subagent_id, status, result_preview, error_code, now)
                    .await
            }
            NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id,
                request_id,
                kind,
                request,
            } => {
                self.agent_child_approval_requested(
                    &thread_id,
                    &turn_id,
                    subagent_id,
                    request_id,
                    kind,
                    request,
                    now,
                )
                .await
            }
            NormalizedAgentEvent::ContextCompacted {
                before_tokens,
                after_tokens,
                failed,
                reason,
            } => {
                self.agent_context_compacted(
                    &thread_id,
                    &turn_id,
                    ContextCompactionPayload {
                        before_tokens,
                        after_tokens,
                        failed,
                        reason,
                    },
                    now,
                )
                .await
            }
            NormalizedAgentEvent::TurnCompleted { usage } => {
                self.agent_turn_completed(turn, usage, now).await
            }
            NormalizedAgentEvent::TurnFailed {
                error_code,
                message: _,
            } => self.agent_turn_failed(turn, error_code, now).await,
            NormalizedAgentEvent::AuthRequired { message } => {
                self.agent_auth_required(turn, message, now).await
            }
            NormalizedAgentEvent::Unknown => Ok(()),
        }
    }

    async fn agent_turn_started(
        &self,
        turn: Turn,
        provider_session_id: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        let mut updated = turn;
        updated.status = TurnStatus::Running;
        if updated.started_at.is_none() {
            updated.started_at = Some(now);
        }

        let mut transaction = self.storage.write_pool().begin().await?;
        sqlx::query(
            "UPDATE proj_turns SET status = 'running', started_at = COALESCE(started_at, ?) \
             WHERE turn_id = ?",
        )
        .bind(now)
        .bind(&turn_id)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'working', \
             provider_session_id = COALESCE(?, provider_session_id), updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(provider_session_id.as_deref())
        .bind(now)
        .bind(&thread_id)
        .execute(&mut *transaction)
        .await?;

        let current_thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
        let mut events = vec![("turn_started", ServerEvent::TurnStarted { turn: updated })];
        let mut actions = Vec::new();
        let mut staged_turns = staged.into_iter();
        // Only the first staged message joins the turn that just became ready; the remaining ones
        // can no longer be steered, so they rejoin the ordinary queue without a stage marker.
        if let Some(mut promoted) = staged_turns.next() {
            sqlx::query(
                "UPDATE proj_turns SET status = 'completed', steer_when_ready_turn_id = NULL, \
                 finished_at = ? WHERE turn_id = ?",
            )
            .bind(now)
            .bind(&promoted.turn_id)
            .execute(&mut *transaction)
            .await?;
            promoted.status = TurnStatus::Completed;
            promoted.steer_when_ready_turn_id = None;
            promoted.finished_at = Some(now);
            let resolved_attachments = match self
                .storage
                .resolve_attachments(&thread_id, &promoted.user_message.attachments)
                .await
            {
                Ok(resolved) => resolved,
                Err(error) => {
                    tracing::warn!(
                        turn_id = %promoted.turn_id,
                        %error,
                        "resolving staged-turn attachments failed"
                    );
                    Vec::new()
                }
            };
            actions.push(Action::Steer {
                turn_id: turn_id.clone(),
                input: SteerInput {
                    text: promoted.user_message.text.clone(),
                    attachments: promoted.user_message.attachments.clone(),
                    resolved_attachments,
                },
            });
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn: promoted }));
        }
        let demoted = demote_staged(&mut transaction, &thread_id, staged_turns.collect()).await?;
        for turn in demoted {
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
        events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: current_thread.clone(),
            },
        ));
        if !actions.is_empty() {
            let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;
            events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.clone(),
                    queue_held: current_thread.queue_held,
                    queued_turn_ids,
                },
            ));
        }
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.execute(actions).await;
        Ok(())
    }

    async fn push_delta(
        &self,
        thread_id: &str,
        text: &str,
        reasoning: bool,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let (event, checkpoint) = {
            let mut guard = buffer.lock().await;
            let event = if reasoning {
                guard.push_reasoning(text).await?
            } else {
                guard.push_text(text).await?
            };
            let checkpoint = guard.checkpoint_if_due(now).await?;
            (event, checkpoint)
        };
        self.bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: thread_stream_id(thread_id),
            event,
        });
        if let Some(checkpoint) = checkpoint {
            let transaction = self.storage.write_pool().begin().await?;
            self.finalize(
                transaction,
                thread_id,
                &[("checkpoint", checkpoint)],
                None,
                now,
            )
            .await?;
        }
        Ok(())
    }

    async fn agent_tool_started(
        &self,
        thread_id: &str,
        turn_id: &str,
        tool_call_id: String,
        name: String,
        input: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let progress = if let Some(buffer) = self.bus.buffer_for(thread_id) {
            let mut guard = buffer.lock().await;
            guard.tool_started_with_input(&tool_call_id, &name, &input, now)
        } else {
            let classified = classify(&name, &input);
            ToolCallProgress {
                tool_call_id,
                name,
                status: ToolCallStatus::Running,
                output_preview: None,
                blob_sha256: None,
                category: Some(classified.category),
                title: classified.title,
                input: classified.display_input,
                input_truncated: classified.input_truncated,
                started_at: Some(now),
                finished_at: None,
                exit_code: None,
                metadata: classified.metadata,
            }
        };
        let event = ServerEvent::ToolProgress {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            progress,
        };
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(
            transaction,
            thread_id,
            &[("tool_progress", event)],
            None,
            now,
        )
        .await
    }

    async fn agent_tool_input(
        &self,
        thread_id: &str,
        turn_id: &str,
        tool_call_id: String,
        input: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let progress = {
            let mut guard = buffer.lock().await;
            guard.tool_input(&tool_call_id, &input)
        };
        let Some(progress) = progress else {
            return Ok(());
        };
        let event = ServerEvent::ToolProgress {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            progress,
        };
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(
            transaction,
            thread_id,
            &[("tool_progress", event)],
            None,
            now,
        )
        .await
    }

    async fn agent_tool_output(
        &self,
        thread_id: &str,
        tool_call_id: String,
        chunk: String,
        now: i64,
    ) -> Result<(), CoreError> {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let event = {
            let mut guard = buffer.lock().await;
            guard.push_tool_output(&tool_call_id, &chunk).await?
        };
        if let Some(event) = event {
            let transaction = self.storage.write_pool().begin().await?;
            self.finalize(
                transaction,
                thread_id,
                &[("tool_progress", event)],
                None,
                now,
            )
            .await?;
        }
        Ok(())
    }

    async fn agent_tool_completed(
        &self,
        thread_id: &str,
        turn_id: &str,
        tool_call_id: String,
        completion: ToolCompletion,
        now: i64,
    ) -> Result<(), CoreError> {
        let ToolCompletion {
            status,
            output_preview,
            exit_code,
            metadata,
        } = completion;
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return Ok(());
        };
        let (progress, checkpoint) = {
            let mut guard = buffer.lock().await;
            if let Some(preview) = output_preview
                .as_deref()
                .filter(|preview| !preview.is_empty())
            {
                // An adapter may report a tool's result only in its terminal frame; route it
                // through the buffer so the preview, and any spilled blob, reaches the client.
                guard.push_completion_output(&tool_call_id, preview).await?;
            }
            guard.tool_completed_with_evidence(
                &tool_call_id,
                status,
                exit_code,
                metadata.clone(),
                now,
            );
            let progress = guard
                .snapshot()
                .active_tools
                .into_iter()
                .find(|tool| tool.tool_call_id == tool_call_id)
                .unwrap_or(ToolCallProgress {
                    tool_call_id,
                    name: String::new(),
                    status,
                    output_preview,
                    blob_sha256: None,
                    category: None,
                    title: None,
                    input: None,
                    input_truncated: None,
                    started_at: None,
                    finished_at: Some(now),
                    exit_code,
                    metadata,
                });
            let checkpoint = guard.checkpoint_if_due(now).await?;
            (progress, checkpoint)
        };
        let progress_event = ServerEvent::ToolProgress {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            progress,
        };
        let mut events = vec![("tool_progress", progress_event)];
        if let Some(checkpoint) = checkpoint {
            events.push(("checkpoint", checkpoint));
        }
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(transaction, thread_id, &events, None, now)
            .await
    }

    async fn agent_approval_requested(
        &self,
        thread_id: &str,
        turn_id: &str,
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
        now: i64,
    ) -> Result<(), CoreError> {
        let approval_id = format!("{turn_id}:{request_id}");
        let approval = Approval {
            approval_id: approval_id.clone(),
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            subagent_id: None,
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        let mut transaction = self.storage.write_pool().begin().await?;
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, kind, status, request_json, created_at) \
             VALUES (?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(thread_id)
        .bind(turn_id)
        .bind(kind.as_str())
        .bind(serde_json::to_string(&request)?)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("UPDATE proj_turns SET status = 'waiting_approval' WHERE turn_id = ?")
            .bind(turn_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'waiting_approval', updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(thread_id)
        .execute(&mut *transaction)
        .await?;
        let thread_after = load_thread(&mut transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        self.finalize(
            transaction,
            thread_id,
            &[
                (
                    "approval_requested",
                    ServerEvent::ApprovalRequested {
                        approval: approval.clone(),
                    },
                ),
                (
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after,
                    },
                ),
            ],
            None,
            now,
        )
        .await?;
        self.bus.insert_pending_approval(&approval);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn agent_subagent_started(
        &self,
        turn: &Turn,
        subagent_id: String,
        parent_tool_call_id: Option<String>,
        title: String,
        prompt: String,
        capabilities: SubagentCapabilities,
        now: i64,
    ) -> Result<(), CoreError> {
        let run = SubagentRun {
            subagent_id,
            thread_id: turn.thread_id.clone(),
            parent_turn_id: Some(turn.turn_id.clone()),
            parent_tool_call_id,
            provider: turn.provider.clone(),
            model: turn.model.clone(),
            title,
            prompt,
            status: SubagentStatus::Running,
            progress: None,
            result_preview: None,
            error_code: None,
            started_at: now,
            finished_at: None,
            capabilities,
            item_count: 0,
            last_sequence: 0,
        };
        let mut transaction = self.storage.write_pool().begin().await?;
        Storage::insert_subagent_run_in_tx(&mut transaction, &run).await?;
        self.finalize(
            transaction,
            &run.thread_id,
            &[(
                "subagent_started",
                ServerEvent::SubagentStarted { run: run.clone() },
            )],
            None,
            now,
        )
        .await?;
        Ok(())
    }

    async fn agent_subagent_progress(
        &self,
        subagent_id: &str,
        progress: String,
        _now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.write_pool().begin().await?;
        let Some(mut run) = Storage::get_subagent_in_tx(&mut transaction, subagent_id).await?
        else {
            return Ok(());
        };
        if subagents::run_is_terminal(run.status) {
            return Ok(());
        }
        run.progress = Some(progress);
        Storage::update_subagent_run_in_tx(&mut transaction, &run).await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn agent_subagent_item(
        &self,
        thread_id: &str,
        subagent_id: &str,
        kind: SubagentItemKind,
        text: String,
        blob_sha256: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.write_pool().begin().await?;
        let Some(mut run) = Storage::get_subagent_in_tx(&mut transaction, subagent_id).await?
        else {
            return Ok(());
        };
        if subagents::run_is_terminal(run.status) {
            return Ok(());
        }
        let mut cursor = SubagentCursor::resume(run.item_count, run.last_sequence);
        let (ordinal, sequence) = cursor.advance();
        let (bounded, cut_now) = subagents::bounded_item_text(&text);
        let blob_sha256 = match blob_sha256 {
            Some(digest) => Some(digest),
            None if cut_now => Some(self.blobs.put(text.as_bytes()).await?),
            None => None,
        };
        let item = SubagentItem {
            item_id: uuid::Uuid::now_v7().to_string(),
            ordinal,
            sequence,
            kind,
            text: bounded,
            text_truncated: cut_now,
            blob_sha256,
            created_at: now,
        };
        Storage::insert_subagent_item_in_tx(&mut transaction, subagent_id, &item).await?;
        run.item_count = cursor.item_count();
        run.last_sequence = cursor.last_sequence();
        Storage::update_subagent_run_in_tx(&mut transaction, &run).await?;
        self.finalize(
            transaction,
            thread_id,
            &[(
                "subagent_delta",
                ServerEvent::SubagentDelta {
                    thread_id: thread_id.to_owned(),
                    subagent_id: subagent_id.to_owned(),
                    item: item.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok(())
    }

    async fn agent_subagent_completed(
        &self,
        subagent_id: &str,
        status: SubagentStatus,
        result_preview: Option<String>,
        error_code: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
        let mut transaction = self.storage.write_pool().begin().await?;
        let Some(mut run) = Storage::get_subagent_in_tx(&mut transaction, subagent_id).await?
        else {
            return Ok(());
        };
        if subagents::run_is_terminal(run.status) {
            return Ok(());
        }
        run.status = status;
        run.progress = None;
        run.result_preview = result_preview;
        run.error_code = error_code;
        run.finished_at = Some(now);
        Storage::update_subagent_run_in_tx(&mut transaction, &run).await?;
        let thread_id = run.thread_id.clone();
        self.finalize(
            transaction,
            &thread_id,
            &[(
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: thread_id.clone(),
                    run: run.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn agent_child_approval_requested(
        &self,
        thread_id: &str,
        turn_id: &str,
        subagent_id: String,
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
        now: i64,
    ) -> Result<(), CoreError> {
        let approval_id = format!("{turn_id}:{request_id}");
        let approval = Approval {
            approval_id: approval_id.clone(),
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            subagent_id: Some(subagent_id),
            kind,
            status: ApprovalStatus::Pending,
            request: request.clone(),
            decision: None,
            resolved_by_client: None,
            created_at: now,
            resolved_at: None,
        };
        let mut transaction = self.storage.write_pool().begin().await?;
        sqlx::query(
            "INSERT INTO proj_approvals \
             (approval_id, thread_id, turn_id, subagent_id, kind, status, request_json, created_at) \
             VALUES (?, ?, ?, ?, ?, 'pending', ?, ?)",
        )
        .bind(&approval_id)
        .bind(thread_id)
        .bind(turn_id)
        .bind(approval.subagent_id.as_deref())
        .bind(kind.as_str())
        .bind(serde_json::to_string(&request)?)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        self.finalize(
            transaction,
            thread_id,
            &[(
                "approval_requested",
                ServerEvent::ApprovalRequested {
                    approval: approval.clone(),
                },
            )],
            None,
            now,
        )
        .await?;
        self.bus.insert_pending_approval(&approval);
        Ok(())
    }

    /// Persist one provider context compaction as a timeline divider.
    ///
    /// The divider is an activity rather than a tool row, so it never appears in tool category
    /// counts while still reaching the timeline with its token counts or failure reason.
    async fn agent_context_compacted(
        &self,
        thread_id: &str,
        turn_id: &str,
        payload: ContextCompactionPayload,
        now: i64,
    ) -> Result<(), CoreError> {
        let activity = Activity {
            activity_id: uuid::Uuid::now_v7().to_string(),
            thread_id: thread_id.to_owned(),
            turn_id: Some(turn_id.to_owned()),
            kind: ActivityKind::ContextCompaction,
            summary: if payload.failed {
                "Context compaction failed".to_owned()
            } else {
                "Context compacted".to_owned()
            },
            payload: serde_json::to_value(payload)?,
            created_at: now,
        };
        let transaction = self.storage.write_pool().begin().await?;
        self.finalize(
            transaction,
            thread_id,
            &[("activity", ServerEvent::Activity { activity })],
            None,
            now,
        )
        .await
    }

    async fn agent_turn_completed(
        &self,
        turn: Turn,
        usage: Option<braid_protocol::domain::TurnUsage>,
        now: i64,
    ) -> Result<(), CoreError> {
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        // The hot buffer holds the only copy of the streamed text, reasoning, overflow digest and
        // tool calls, so snapshot it before the transaction opens and persist that same snapshot in
        // the row the completion event carries.
        let mut outputs = self.snapshot_outputs(&thread_id, &turn_id).await;
        outputs.assistant_blob_sha256 = self.complete_text_digest(&outputs).await?;

        let mut transaction = self.storage.write_pool().begin().await?;
        // A cancel, failure or credential abort can make the turn terminal after this completion
        // frame was queued. Claiming the completion with a guarded update detects that: a stale
        // frame then keeps the first terminal outcome, its outputs and its event stream instead of
        // flipping the row again and promoting or dispatching a successor for a turn that already
        // finished.
        let claimed = sqlx::query(
            "UPDATE proj_turns SET status = 'completed', finished_at = ? \
             WHERE turn_id = ? AND status NOT IN ('cancelled', 'interrupted', 'failed', 'completed')",
        )
        .bind(now)
        .bind(&turn_id)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() == 0 {
            return Ok(());
        }
        let completed = Storage::update_turn_outputs_in_tx(
            &mut transaction,
            &turn_id,
            TurnStatus::Completed,
            outputs.assistant_message.as_deref(),
            outputs.reasoning_summary.as_deref(),
            outputs.assistant_blob_sha256.as_deref(),
            &outputs.tool_calls,
            usage.as_ref(),
            None,
            now,
        )
        .await?;

        let current_thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
        // A child the provider never reported as finished must not outlive its terminal parent.
        let closed_children = subagents::close_turn_child_runs(
            &mut transaction,
            &turn_id,
            SubagentStatus::Cancelled,
            now,
        )
        .await?;
        let mut events = vec![(
            "turn_completed",
            ServerEvent::TurnCompleted { turn: completed },
        )];
        for run in closed_children {
            events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        let mut actions = Vec::new();
        let mut staged_turns = staged.into_iter();

        if let Some(mut promoted) = staged_turns.next() {
            sqlx::query(
                "UPDATE proj_turns SET status = 'preparing', steer_when_ready_turn_id = NULL, \
                 queue_position = NULL WHERE turn_id = ?",
            )
            .bind(&promoted.turn_id)
            .execute(&mut *transaction)
            .await?;
            sqlx::query(
                "UPDATE proj_threads SET status = 'preparing', updated_at = ? WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
            promoted.status = TurnStatus::Preparing;
            promoted.steer_when_ready_turn_id = None;
            promoted.queue_position = None;
            // Whatever could not be handed to the promoted turn becomes an ordinary queued turn,
            // because a finished target can no longer receive a staged message.
            let demoted =
                demote_staged(&mut transaction, &thread_id, staged_turns.collect()).await?;

            let thread_after = load_thread(&mut transaction, &thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            let cwd = thread_cwd(&mut transaction, &thread_after).await?;
            let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;
            events.push((
                "turn_started",
                ServerEvent::TurnStarted {
                    turn: promoted.clone(),
                },
            ));
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after.clone(),
                },
            ));
            for turn in demoted {
                events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
            }
            events.push((
                "queue_changed",
                ServerEvent::QueueChanged {
                    thread_id: thread_id.clone(),
                    queue_held: thread_after.queue_held,
                    queued_turn_ids,
                },
            ));
            actions.push(Action::Dispatch {
                thread: Box::new(thread_after),
                turn: Box::new(promoted),
                cwd,
                handoff: None,
            });
        } else if current_thread.status == ThreadStatus::AuthRequired {
            // A missing credential outlives the turn, so the thread stays actionable instead of
            // silently draining its queue.
        } else if !current_thread.queue_held {
            if let Some((next, thread_after)) =
                auto_dequeue(&mut transaction, &thread_id, now).await?
            {
                let cwd = thread_cwd(&mut transaction, &thread_after).await?;
                events.push((
                    "turn_started",
                    ServerEvent::TurnStarted { turn: next.clone() },
                ));
                events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after.clone(),
                    },
                ));
                actions.push(Action::Dispatch {
                    thread: Box::new(thread_after),
                    turn: Box::new(next),
                    cwd,
                    handoff: None,
                });
            } else {
                sqlx::query(
                    "UPDATE proj_threads SET status = 'idle', updated_at = ? WHERE thread_id = ?",
                )
                .bind(now)
                .bind(&thread_id)
                .execute(&mut *transaction)
                .await?;
                let thread_after = load_thread(&mut transaction, &thread_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                events.push((
                    "thread_updated",
                    ServerEvent::ThreadUpdated {
                        thread: thread_after,
                    },
                ));
            }
        } else {
            sqlx::query(
                "UPDATE proj_threads SET status = 'idle', updated_at = ? WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
            let thread_after = load_thread(&mut transaction, &thread_id)
                .await?
                .ok_or(CoreError::NotFound)?;
            events.push((
                "thread_updated",
                ServerEvent::ThreadUpdated {
                    thread: thread_after,
                },
            ));
        }

        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.bus.remove_buffer(&thread_id);
        self.execute(actions).await;
        Ok(())
    }

    async fn agent_turn_failed(
        &self,
        turn: Turn,
        error_code: String,
        now: i64,
    ) -> Result<(), CoreError> {
        // One terminal transition per turn: a failure that follows an auth abort or a completion
        // must not rewrite the outputs the first transition persisted.
        if is_terminal(turn.status) {
            return Ok(());
        }
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        let outputs = self.snapshot_outputs(&thread_id, &turn_id).await;

        let mut transaction = self.storage.write_pool().begin().await?;
        let failed = Storage::update_turn_outputs_in_tx(
            &mut transaction,
            &turn_id,
            TurnStatus::Failed,
            outputs.assistant_message.as_deref(),
            outputs.reasoning_summary.as_deref(),
            outputs.assistant_blob_sha256.as_deref(),
            &outputs.tool_calls,
            None,
            Some(&error_code),
            now,
        )
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'error', queue_held = 1, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(&thread_id)
        .execute(&mut *transaction)
        .await?;
        let approvals =
            cancel_pending_approvals(&mut transaction, &thread_id, &turn_id, now).await?;
        // A staged message can never reach a failed turn, so it becomes an ordinary queued turn
        // instead of keeping a marker that points at a finished turn.
        let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
        let demoted = demote_staged(&mut transaction, &thread_id, staged).await?;
        let thread_after = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;

        let mut events = vec![("turn_updated", ServerEvent::TurnUpdated { turn: failed })];
        for turn in demoted {
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread_after,
            },
        ));
        // The queue stays held for this terminal transition, emitted once whether or not a staged
        // message had to be demoted into it.
        events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.clone(),
                queue_held: true,
                queued_turn_ids,
            },
        ));
        // A child still running under a failed turn is closed with the same commit.
        let closed_children = subagents::close_turn_child_runs(
            &mut transaction,
            &turn_id,
            SubagentStatus::Failed,
            now,
        )
        .await?;
        for run in closed_children {
            events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.release_terminal_state(TerminalCleanup {
            thread_id,
            cancelled_approvals: approvals,
        });
        Ok(())
    }

    async fn agent_auth_required(
        &self,
        turn: Turn,
        message: String,
        now: i64,
    ) -> Result<(), CoreError> {
        // One terminal transition per turn: an auth abort after another terminal outcome must not
        // rewrite that outcome's persisted outputs.
        if is_terminal(turn.status) {
            return Ok(());
        }
        let thread_id = turn.thread_id.clone();
        let turn_id = turn.turn_id.clone();
        let provider = turn.provider.clone();
        let outputs = self.snapshot_outputs(&thread_id, &turn_id).await;

        let mut transaction = self.storage.write_pool().begin().await?;
        let failed = Storage::update_turn_outputs_in_tx(
            &mut transaction,
            &turn_id,
            TurnStatus::Failed,
            outputs.assistant_message.as_deref(),
            outputs.reasoning_summary.as_deref(),
            outputs.assistant_blob_sha256.as_deref(),
            &outputs.tool_calls,
            None,
            Some("auth_required"),
            now,
        )
        .await?;
        sqlx::query(
            "UPDATE proj_threads SET status = 'auth_required', queue_held = 1, updated_at = ? \
             WHERE thread_id = ?",
        )
        .bind(now)
        .bind(&thread_id)
        .execute(&mut *transaction)
        .await?;
        let approvals =
            cancel_pending_approvals(&mut transaction, &thread_id, &turn_id, now).await?;
        // No staged message can reach a turn that lost its credentials, so it rejoins the queue
        // without a marker that would point at a finished turn.
        let staged = list_staged(&mut transaction, &thread_id, &turn_id).await?;
        let demoted = demote_staged(&mut transaction, &thread_id, staged).await?;
        let thread_after = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
        let queued_turn_ids = queued_ids(&mut transaction, &thread_id).await?;

        let mut events = vec![("turn_updated", ServerEvent::TurnUpdated { turn: failed })];
        for turn in demoted {
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
        for approval in &approvals {
            events.push((
                "approval_resolved",
                ServerEvent::ApprovalResolved {
                    approval: approval.clone(),
                },
            ));
        }
        events.push((
            "thread_updated",
            ServerEvent::ThreadUpdated {
                thread: thread_after,
            },
        ));
        events.push((
            "queue_changed",
            ServerEvent::QueueChanged {
                thread_id: thread_id.clone(),
                queue_held: true,
                queued_turn_ids,
            },
        ));
        events.push((
            "auth_required",
            ServerEvent::AuthRequired {
                thread_id: thread_id.clone(),
                provider: provider.clone(),
                message: message.clone(),
            },
        ));
        events.push((
            "activity",
            ServerEvent::Activity {
                activity: Activity {
                    activity_id: uuid::Uuid::now_v7().to_string(),
                    thread_id: thread_id.clone(),
                    turn_id: Some(turn_id.clone()),
                    kind: ActivityKind::AuthRequired,
                    summary: format!("{provider} requires authentication before it can continue"),
                    payload: json!({ "provider": provider, "message": message }),
                    created_at: now,
                },
            },
        ));
        // A credential abort also ends any child run it left live.
        let closed_children = subagents::close_turn_child_runs(
            &mut transaction,
            &turn_id,
            SubagentStatus::Failed,
            now,
        )
        .await?;
        for run in closed_children {
            events.push((
                "subagent_completed",
                ServerEvent::SubagentCompleted {
                    thread_id: run.thread_id.clone(),
                    run,
                },
            ));
        }
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        self.release_terminal_state(TerminalCleanup {
            thread_id,
            cancelled_approvals: approvals,
        });
        Ok(())
    }

    /// Capture the durable outputs of a thread's hot buffer before a terminal transaction opens.
    ///
    /// The snapshot is taken while the turn is still live so the transaction writes the same text,
    /// reasoning, overflow digest and tool calls that the final event will carry. A buffer that
    /// belongs to a later turn of the same thread is ignored: only the terminating turn's own
    /// output may become its durable record.
    async fn snapshot_outputs(&self, thread_id: &str, turn_id: &str) -> BufferedOutputs {
        let Some(buffer) = self.bus.buffer_for(thread_id) else {
            return BufferedOutputs::default();
        };
        let guard = buffer.lock().await;
        if guard.turn_id() != turn_id {
            return BufferedOutputs::default();
        }
        BufferedOutputs {
            assistant_message: non_empty(guard.assistant_text()),
            reasoning_summary: non_empty(guard.reasoning_text()),
            assistant_blob_sha256: guard.overflow_blob_sha256().map(str::to_owned),
            tool_calls: guard.tool_calls(),
        }
    }

    /// Digest addressing a completed turn's whole assistant answer.
    ///
    /// A stream that overflowed the hot buffer keeps only its newest trailing window in memory while
    /// `assistant_blob_sha256` names the prefix that already left it. Recomposing both and storing
    /// the result makes the persisted digest resolve to the complete answer instead of just the
    /// older part. A stream that never overflowed has no blob and keeps none.
    async fn complete_text_digest(
        &self,
        outputs: &BufferedOutputs,
    ) -> Result<Option<String>, CoreError> {
        let Some(prefix) = outputs.assistant_blob_sha256.as_deref() else {
            return Ok(None);
        };
        let mut full = match self.blobs.get(prefix).await {
            Ok(bytes) => bytes,
            // A missing predecessor only loses history that is no longer reachable; the answer
            // written now still stays addressable.
            Err(CoreError::NotFound) => Vec::new(),
            Err(error) => return Err(error),
        };
        if let Some(trailing) = outputs.assistant_message.as_deref() {
            full.extend_from_slice(trailing.as_bytes());
        }
        Ok(Some(self.blobs.put(&full).await?))
    }

    /// Release the in-memory state of a turn whose terminal cleanup already committed.
    fn release_terminal_state(&self, cleanup: TerminalCleanup) {
        self.release_approval_waiters(&cleanup.thread_id, &cleanup.cancelled_approvals);
        self.bus.remove_buffer(&cleanup.thread_id);
    }

    /// Drop the waiters and mirror entries of approvals that can no longer be resolved.
    fn release_approval_waiters(&self, thread_id: &str, cancelled: &[Approval]) {
        for approval in cancelled {
            // A waiter is registered under the provider's request id, while the persisted approval
            // id prefixes it with the turn; both forms must stop being pending.
            let request_id = approval
                .approval_id
                .split_once(':')
                .map(|(_, request)| request)
                .unwrap_or(&approval.approval_id);
            if !self.router.cancel(request_id) {
                tracing::debug!(
                    approval_id = %approval.approval_id,
                    "cancelled approval no longer had a waiting turn"
                );
            }
        }
        let ids: Vec<String> = cancelled
            .iter()
            .map(|approval| approval.approval_id.clone())
            .collect();
        self.bus.remove_pending_approvals(thread_id, &ids);
    }
}

/// Durable outputs read from a turn's hot buffer at its terminal transition.
#[derive(Default)]
struct BufferedOutputs {
    assistant_message: Option<String>,
    reasoning_summary: Option<String>,
    assistant_blob_sha256: Option<String>,
    tool_calls: Vec<ToolCallProgress>,
}

fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

/// Cancel every pending approval of a turn inside the caller's terminal transaction.
///
/// Each row records a `cancelled` decision with its resolution time so a later response is
/// rejected as already resolved, and the decoded approval carries that state for the event stream.
async fn cancel_pending_approvals(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    turn_id: &str,
    now: i64,
) -> Result<Vec<Approval>, CoreError> {
    let sql = format!(
        "SELECT {APPROVAL_COLUMNS} FROM proj_approvals \
         WHERE thread_id = ? AND turn_id = ? AND status = 'pending' \
         ORDER BY created_at, approval_id"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .bind(turn_id)
        .fetch_all(&mut **transaction)
        .await?;
    let decision = ApprovalDecision {
        outcome: ApprovalOutcome::Cancelled,
        modified_input: None,
        answer: None,
        answers: None,
        answers_grouped: None,
    };
    let decision_json = serde_json::to_string(&decision)?;
    let mut cancelled = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut approval = approval_from_row(row)?;
        sqlx::query(
            "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, resolved_at = ? \
             WHERE approval_id = ?",
        )
        .bind(&decision_json)
        .bind(now)
        .bind(&approval.approval_id)
        .execute(&mut **transaction)
        .await?;
        approval.status = ApprovalStatus::Cancelled;
        approval.decision = Some(decision.clone());
        approval.resolved_at = Some(now);
        cancelled.push(approval);
    }
    Ok(cancelled)
}

async fn load_workspace(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<Option<Workspace>, CoreError> {
    let sql = format!("SELECT {WORKSPACE_COLUMNS} FROM proj_workspaces WHERE workspace_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(workspace_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(workspace_from_row).transpose()
}

/// Whether a workspace still accepts mutations.
async fn workspace_is_active(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<bool, CoreError> {
    Ok(load_workspace(transaction, workspace_id)
        .await?
        .is_some_and(|workspace| workspace.status == WorkspaceStatus::Active))
}

/// Identifier of a project's main workspace.
async fn main_workspace_id(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<Option<String>, CoreError> {
    Ok(sqlx::query_scalar(
        "SELECT workspace_id FROM proj_workspaces \
         WHERE project_id = ? AND kind = 'main' ORDER BY created_at LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(&mut **transaction)
    .await?)
}

/// Whether any thread of the named workspaces still has an active or queued turn.
async fn turns_busy(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_ids: &[&str],
) -> Result<bool, CoreError> {
    let mut busy = false;
    for workspace_id in workspace_ids {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM proj_turns t JOIN proj_threads th ON t.thread_id = th.thread_id \
             WHERE th.workspace_id = ? AND t.status IN \
             ('preparing', 'running', 'waiting_approval', 'queued')",
        )
        .bind(workspace_id)
        .fetch_one(&mut **transaction)
        .await?;
        busy |= count > 0;
    }
    Ok(busy)
}

/// Whether a branch name is a safe, well-formed short branch reference.
fn valid_branch_name(branch: &str) -> bool {
    if branch.is_empty()
        || branch.starts_with('-')
        || branch.starts_with('.')
        || branch.ends_with('.')
        || branch.ends_with('/')
        || branch.ends_with(".lock")
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains("//")
    {
        return false;
    }
    !branch.chars().any(|character| {
        character.is_control()
            || character.is_whitespace()
            || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\0')
    })
}

/// The thread's ordinary queued turns in queue order.
async fn ordinary_queued_in_order(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    Ok(list_staged_or_queue(transaction, thread_id)
        .await?
        .into_iter()
        .filter(|turn| turn.steer_when_ready_turn_id.is_none())
        .collect())
}

/// Renumber the ordinary queued turns to dense positions `1..=N` in their current order.
async fn compact_ordinary_queue(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let queued = ordinary_queued_in_order(transaction, thread_id).await?;
    let mut compacted = Vec::with_capacity(queued.len());
    for (index, mut turn) in queued.into_iter().enumerate() {
        let position = index as u32 + 1;
        if turn.queue_position != Some(position) {
            sqlx::query("UPDATE proj_turns SET queue_position = ? WHERE turn_id = ?")
                .bind(i64::from(position))
                .bind(&turn.turn_id)
                .execute(&mut **transaction)
                .await?;
            turn.queue_position = Some(position);
        }
        compacted.push(turn);
    }
    Ok(compacted)
}

/// Committed queue projection of a thread.
async fn queue_changed_event(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    queue_held: bool,
) -> Result<(&'static str, ServerEvent), CoreError> {
    Ok((
        "queue_changed",
        ServerEvent::QueueChanged {
            thread_id: thread_id.to_owned(),
            queue_held,
            queued_turn_ids: queued_ids(transaction, thread_id).await?,
        },
    ))
}

/// Whether every attachment exists and was uploaded for this thread.
async fn attachments_belong_to_thread(
    storage: &Storage,
    thread_id: &str,
    attachment_ids: &[String],
) -> Result<bool, CoreError> {
    for attachment_id in attachment_ids {
        let Some(record) = storage.get_attachment(attachment_id).await? else {
            return Ok(false);
        };
        if record.thread_id.as_deref() != Some(thread_id) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The oldest active turn of a thread, or a terminal turn whose provider run is still supervised.
fn active_turn(turns: &[Turn], is_supervised: impl Fn(&str) -> bool) -> Option<ActiveTurn> {
    turns
        .iter()
        .filter(|turn| is_active(turn.status))
        .min_by_key(|turn| turn.ordinal)
        .map(|turn| ActiveTurn {
            turn_id: turn.turn_id.clone(),
            status: turn.status,
            provider: turn.provider.clone(),
            stopping: false,
        })
        .or_else(|| {
            turns
                .iter()
                .filter(|turn| is_terminal(turn.status) && is_supervised(&turn.turn_id))
                .min_by_key(|turn| turn.ordinal)
                .map(|turn| ActiveTurn {
                    turn_id: turn.turn_id.clone(),
                    status: turn.status,
                    provider: turn.provider.clone(),
                    stopping: true,
                })
        })
}

fn is_active(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Preparing | TurnStatus::Running | TurnStatus::WaitingApproval
    )
}

fn is_terminal(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Completed
            | TurnStatus::Failed
            | TurnStatus::Cancelled
            | TurnStatus::Interrupted
    )
}

/// Map a client decision to the status a resolved approval row records.
///
/// Answering is never approving: a structured question, and any other request answered with text,
/// records `answered` so a client can tell a reply from a yes/no decision.
fn resolved_status(outcome: ApprovalOutcome) -> ApprovalStatus {
    match outcome {
        ApprovalOutcome::Approved => ApprovalStatus::Approved,
        ApprovalOutcome::Denied => ApprovalStatus::Denied,
        ApprovalOutcome::Answered => ApprovalStatus::Answered,
        ApprovalOutcome::Cancelled => ApprovalStatus::Cancelled,
        ApprovalOutcome::Unknown => ApprovalStatus::Denied,
    }
}

/// Persist a Quick Action approval inside the caller's transaction.
///
/// The runtime owns the transaction, so the approval row and its event commit together; calling
/// the storage helper here would need a second writer connection and could never see the unit of
/// work it belongs to.
async fn insert_action_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval: &ActionApprovalRecord,
) -> Result<(), CoreError> {
    sqlx::query(
        "INSERT INTO proj_action_approvals \
         (approval_id, project_id, workspace_id, thread_id, action_id, canonical_commands_json, \
          command_sha256, status, outcome, created_at, resolved_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&approval.approval_id)
    .bind(&approval.project_id)
    .bind(&approval.workspace_id)
    .bind(&approval.thread_id)
    .bind(&approval.action_id)
    .bind(&approval.canonical_commands_json)
    .bind(&approval.command_sha256)
    .bind(approval.status.as_str())
    .bind(approval.outcome.map(|outcome| outcome.as_str()))
    .bind(approval.created_at)
    .bind(approval.resolved_at)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Persist a resolution of a Quick Action approval inside the caller's transaction.
async fn update_action_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval: &ActionApprovalRecord,
) -> Result<(), CoreError> {
    sqlx::query(
        "UPDATE proj_action_approvals SET status = ?, outcome = ?, resolved_at = ? \
         WHERE approval_id = ?",
    )
    .bind(approval.status.as_str())
    .bind(approval.outcome.map(|outcome| outcome.as_str()))
    .bind(approval.resolved_at)
    .bind(&approval.approval_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Route an approval event to the requesting thread's stream, or to the whole workspace when the
/// request carried no thread attribution.
fn push_action_event(
    outcome: &mut Outcome,
    thread_id: Option<&str>,
    workspace_id: &str,
    event_type: &'static str,
    event: ServerEvent,
) {
    match thread_id {
        Some(_) => outcome.events.push((event_type, event)),
        None => outcome.notices.push(WorkspaceNotice {
            workspace_id: workspace_id.to_owned(),
            event,
        }),
    }
}

/// Timeline history for one resolved structured question.
///
/// The payload carries the recorded fields with the submitted answers in field order; draft text
/// that never reached the decision is not part of it.
fn user_question_activity(
    approval: &Approval,
    submission: &QuestionSubmission,
    now: i64,
) -> Activity {
    let questions: Vec<Value> = submission
        .fields
        .iter()
        .enumerate()
        .map(|(index, field)| {
            let mut question = json!({ "id": field.id.clone(), "text": field.text.clone() });
            // A multi-select field records every selected value; the display string joins them for
            // a reader that only shows one line per question.
            if let Some(group) = submission.groups.get(index) {
                let selected: Vec<&str> = group
                    .iter()
                    .map(String::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .collect();
                if !selected.is_empty() {
                    question["answer"] = json!(selected.join(", "));
                }
            }
            question
        })
        .collect();
    let summary = match submission.fields.as_slice() {
        [] => "Answered a question".to_owned(),
        [field] if !field.text.is_empty() => field.text.clone(),
        fields => format!("Answered {} questions", fields.len()),
    };
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: approval.thread_id.clone(),
        turn_id: Some(approval.turn_id.clone()),
        kind: ActivityKind::UserQuestion,
        summary,
        payload: json!({ "questions": questions, "answers": submission.answers }),
        created_at: now,
    }
}

/// Warning activity raised by a setup action that was refused or could not start.
fn setup_warning_activity(thread: &Thread, warning: &TrustWarning, now: i64) -> Activity {
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread.thread_id.clone(),
        turn_id: None,
        kind: ActivityKind::System,
        summary: warning.message.clone(),
        payload: json!({ "action_id": warning.action_id }),
        created_at: now,
    }
}

/// Timeline card describing the checkout and ordered setup actions of a new worktree.
fn push_worktree_setup_card(
    thread: &Thread,
    workspace: &Workspace,
    setup_actions: Vec<WorktreeSetupAction>,
    now: i64,
    outcome: &mut Outcome,
) -> Result<(), CoreError> {
    let payload = WorktreeSetupPayload {
        branch: workspace.branch_name.clone(),
        base_branch: workspace.base_branch.clone(),
        path: workspace.worktree_path.clone(),
        setup_actions,
    };
    outcome.events.push((
        "activity",
        ServerEvent::Activity {
            activity: Activity {
                activity_id: uuid::Uuid::now_v7().to_string(),
                thread_id: thread.thread_id.clone(),
                turn_id: None,
                kind: ActivityKind::WorktreeSetup,
                summary: format!("Worktree {} setup", workspace.branch_name),
                payload: serde_json::to_value(payload)?,
                created_at: now,
            },
        },
    ));
    Ok(())
}

/// Rejection returned by a fork request that must not write any row.
fn fork_refusal(command_id: &str, code: ErrorCode, message: String) -> CommandResponse {
    CommandResponse {
        command_id: command_id.to_owned(),
        status: CommandStatus::Rejected,
        data: Value::Null,
        error: Some(ErrorBody {
            code,
            message,
            detail: None,
        }),
    }
}

/// Rejection for a lifecycle command that addresses a thread this host does not know.
fn thread_not_found(thread_id: &str) -> Outcome {
    Outcome::rejected_with(
        thread_id,
        ErrorCode::NotFound,
        format!("thread `{thread_id}` does not exist"),
    )
}

/// Longest snooze accepted by the arrangement commands, in milliseconds: ten 365-day years.
const MAX_SNOOZE_AHEAD_MS: i64 = 10 * 365 * 24 * 60 * 60 * 1000;

/// Rejection for an arrangement command that cannot act on an archived thread.
fn thread_arrangement_archived(thread_id: &str, action: &str) -> Outcome {
    Outcome::rejected_with(
        thread_id,
        ErrorCode::InvalidState,
        format!("an archived thread cannot be {action}; unarchive it first"),
    )
}

/// Accept an arrangement command with its refreshed thread and the committed update event.
fn arrangement_accepted(thread: Thread) -> Result<Outcome, CoreError> {
    let mut outcome = Outcome::accepted(thread.thread_id.clone());
    outcome.events.push((
        "thread_updated",
        ServerEvent::ThreadUpdated {
            thread: thread.clone(),
        },
    ));
    outcome.data = serde_json::to_value(&thread)?;
    Ok(outcome)
}

/// Rejection for a lifecycle command whose thread still owns a turn.
fn thread_lifecycle_busy(thread_id: &str, action: &str) -> Outcome {
    Outcome::rejected_with(
        thread_id,
        ErrorCode::InvalidState,
        format!(
            "a thread with an active or queued turn cannot be {action}; cancel or finish the \
             turn first"
        ),
    )
}

/// Rejection returned by a command this runtime build does not execute.
fn not_handled_by_runtime() -> Outcome {
    Outcome {
        thread_id: String::new(),
        events: Vec::new(),
        notices: Vec::new(),
        data: json!({}),
        actions: Vec::new(),
        status: CommandStatus::Rejected,
        error: Some(ErrorBody {
            code: ErrorCode::Unsupported,
            message: "command is not handled by the serial runtime".to_owned(),
            detail: None,
        }),
        terminal_cleanup: None,
    }
}

/// The persisted prompt of a turn that waits behind an active one.
///
/// A cross-provider handoff is prepared before its transaction opens, but a queued turn is
/// dispatched only after the active turn finishes. Storing the summary with the queued message
/// carries it into that later dispatch without asking the fast model a second time; the
/// immediate-dispatch path injects the same summary into the provider context only.
fn queued_user_message(message: &UserMessage, handoff: Option<&PreparedHandoff>) -> UserMessage {
    match handoff {
        Some(handoff) => UserMessage {
            text: format!("{}\n\n{}", handoff.summary, message.text),
            attachments: message.attachments.clone(),
        },
        None => message.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_turn(
    thread_id: &str,
    ordinal: i64,
    status: TurnStatus,
    queue_position: Option<u32>,
    steer_when_ready_turn_id: Option<String>,
    provider: String,
    model: String,
    reasoning_effort: Option<String>,
    user_message: UserMessage,
    now: i64,
) -> Turn {
    Turn {
        turn_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread_id.to_owned(),
        ordinal,
        status,
        queue_position,
        steer_when_ready_turn_id,
        provider,
        model,
        reasoning_effort,
        user_message,
        usage: None,
        error_code: None,
        created_at: now,
        started_at: None,
        finished_at: None,
        assistant_message: None,
        reasoning_summary: None,
        assistant_blob_sha256: None,
        checkpoint_id: None,
        tool_calls: Vec::new(),
        rolled_back_at: None,
        rolled_back_by_checkpoint_id: None,
    }
}

async fn append_event(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    event_type: &str,
    event: &ServerEvent,
    now: i64,
) -> Result<i64, CoreError> {
    let result = sqlx::query(
        "INSERT INTO events (event_id, stream_id, schema_version, event_type, payload_json, \
         created_at) VALUES (?, ?, 1, ?, ?, ?)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(thread_stream_id(thread_id))
    .bind(event_type)
    .bind(serde_json::to_string(event)?)
    .bind(now)
    .execute(&mut **transaction)
    .await?;
    Ok(result.last_insert_rowid())
}

async fn insert_thread(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
) -> Result<(), CoreError> {
    sqlx::query(
        "INSERT INTO proj_threads \
         (thread_id, project_id, workspace_id, title, status, provider, provider_session_id, model, \
          reasoning_effort, permission_mode, interaction_mode, queue_held, last_event_seq, \
          updated_at, forked_from_thread_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&thread.thread_id)
    .bind(&thread.project_id)
    .bind(&thread.workspace_id)
    .bind(&thread.title)
    .bind(thread.status.as_str())
    .bind(&thread.provider)
    .bind(&thread.provider_session_id)
    .bind(&thread.model)
    .bind(&thread.reasoning_effort)
    .bind(thread.permission_mode.as_str())
    .bind(thread.interaction_mode.as_str())
    .bind(if thread.queue_held { 1i64 } else { 0 })
    .bind(thread.last_event_seq)
    .bind(thread.updated_at)
    .bind(&thread.forked_from_thread_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Copies one source attachment into a target-owned row sharing its blob digest and metadata.
///
/// The source row keeps its own identifier and thread binding; only the copied turn references the
/// returned identifier. Runs inside the caller's transaction so a fork is all-or-nothing.
async fn copy_fork_attachment(
    transaction: &mut Transaction<'_, Sqlite>,
    target_thread_id: &str,
    record: &AttachmentRecord,
) -> Result<String, CoreError> {
    let copied_id = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO attachments \
         (attachment_id, thread_id, sha256, filename, mime_type, size_bytes, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&copied_id)
    .bind(target_thread_id)
    .bind(&record.sha256)
    .bind(&record.filename)
    .bind(&record.mime_type)
    .bind(record.size_bytes)
    .bind(record.created_at)
    .execute(&mut **transaction)
    .await?;
    Ok(copied_id)
}

async fn insert_forked_turn(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    ordinal: i64,
    source: &Turn,
) -> Result<(), CoreError> {
    let user_message_json = serde_json::to_string(&source.user_message)?;
    let usage_json = source
        .usage
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let tool_calls_json = serde_json::to_string(&source.tool_calls)?;
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, provider, \
          model, reasoning_effort, user_message_json, usage_json, error_code, created_at, started_at, \
          finished_at, checkpoint_id, assistant_message, reasoning_summary, assistant_blob_sha256, \
          tool_calls_json, rolled_back_at, rolled_back_by_checkpoint_id) \
         VALUES (?, ?, ?, 'completed', NULL, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, ?, ?)",
    )
    .bind(uuid::Uuid::now_v7().to_string())
    .bind(thread_id)
    .bind(ordinal)
    .bind(&source.provider)
    .bind(&source.model)
    .bind(source.reasoning_effort.as_deref())
    .bind(user_message_json)
    .bind(usage_json)
    .bind(source.error_code.as_deref())
    .bind(source.created_at)
    .bind(source.started_at)
    .bind(source.finished_at)
    .bind(source.assistant_message.as_deref())
    .bind(source.reasoning_summary.as_deref())
    .bind(source.assistant_blob_sha256.as_deref())
    .bind(tool_calls_json)
    .bind(source.rolled_back_at)
    .bind(source.rolled_back_by_checkpoint_id.as_deref())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn insert_turn(
    transaction: &mut Transaction<'_, Sqlite>,
    turn: &Turn,
) -> Result<(), CoreError> {
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, queue_position, steer_when_ready_turn_id, provider, \
          model, reasoning_effort, user_message_json, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&turn.turn_id)
    .bind(&turn.thread_id)
    .bind(turn.ordinal)
    .bind(turn.status.as_str())
    .bind(turn.queue_position.map(i64::from))
    .bind(&turn.steer_when_ready_turn_id)
    .bind(&turn.provider)
    .bind(&turn.model)
    .bind(&turn.reasoning_effort)
    .bind(serde_json::to_string(&turn.user_message)?)
    .bind(turn.created_at)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn load_thread(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Option<Thread>, CoreError> {
    let sql = format!("SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(thread_from_row).transpose()
}

/// Whether an operator locked the thread's title while the command transaction is open.
async fn title_is_locked(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<bool, CoreError> {
    let locked: Option<i64> =
        sqlx::query_scalar("SELECT title_locked FROM proj_threads WHERE thread_id = ?")
            .bind(thread_id)
            .fetch_optional(&mut **transaction)
            .await?;
    Ok(locked.unwrap_or(0) != 0)
}

async fn load_turn(
    transaction: &mut Transaction<'_, Sqlite>,
    turn_id: &str,
) -> Result<Option<Turn>, CoreError> {
    let sql = format!("SELECT {TURN_COLUMNS} FROM proj_turns WHERE turn_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(turn_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(turn_from_row).transpose()
}

async fn load_approval(
    transaction: &mut Transaction<'_, Sqlite>,
    approval_id: &str,
) -> Result<Option<Approval>, CoreError> {
    let sql = format!("SELECT {APPROVAL_COLUMNS} FROM proj_approvals WHERE approval_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(approval_id)
        .fetch_optional(&mut **transaction)
        .await?;
    row.as_ref().map(approval_from_row).transpose()
}

async fn list_turns(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let sql = format!(
        "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? ORDER BY ordinal, created_at"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(turn_from_row).collect()
}

/// Whether a thread currently has a turn that owns the conversation.
async fn thread_has_active_turns(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<bool, CoreError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM proj_turns WHERE thread_id = ? \
         AND status IN ('preparing', 'running', 'waiting_approval', 'queued')",
    )
    .bind(thread_id)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(count > 0)
}

/// Whether any thread of one project still owns a turn that is active or waiting to run.
///
/// A queued turn is pending project work, so it blocks the delete together with the in-flight states.
async fn project_has_active_turns(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<bool, CoreError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM proj_turns t JOIN proj_threads th ON t.thread_id = th.thread_id \
         WHERE th.project_id = ? AND t.status IN ('queued', 'preparing', 'running', 'waiting_approval')",
    )
    .bind(project_id)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(count > 0)
}

/// Read-pool variant of [`project_has_active_turns`] for the pre-transaction session cleanup.
async fn project_has_active_turns_read(
    pool: &SqlitePool,
    project_id: &str,
) -> Result<bool, CoreError> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM proj_turns t JOIN proj_threads th ON t.thread_id = th.thread_id \
         WHERE th.project_id = ? AND t.status IN ('queued', 'preparing', 'running', 'waiting_approval')",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

/// Number of threads that live in one workspace; file restore needs exactly one owner.
async fn thread_count_for_workspace(
    transaction: &mut Transaction<'_, Sqlite>,
    workspace_id: &str,
) -> Result<i64, CoreError> {
    Ok(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM proj_threads WHERE workspace_id = ?")
            .bind(workspace_id)
            .fetch_one(&mut **transaction)
            .await?,
    )
}

/// Highest turn ordinal persisted for a thread.
async fn max_turn_ordinal(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Option<i64>, CoreError> {
    Ok(sqlx::query_scalar::<_, Option<i64>>(
        "SELECT MAX(ordinal) FROM proj_turns WHERE thread_id = ?",
    )
    .bind(thread_id)
    .fetch_one(&mut **transaction)
    .await?)
}

/// Union of the skipped paths recorded by the target and every later turn checkpoint.
///
/// A file restore that would touch one of these paths is reported before the first write so the
/// caller can confirm it; the target's own snapshot and every snapshot the restore would revert
/// contribute.
async fn skipped_paths_for_restore(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    target_ordinal: i64,
) -> Result<Vec<String>, CoreError> {
    let rows = sqlx::query(
        "SELECT c.skipped_files_json FROM checkpoints c \
         JOIN proj_turns t ON t.turn_id = c.turn_id \
         WHERE c.thread_id = ? AND c.kind = 'turn' AND t.ordinal >= ? \
         ORDER BY t.ordinal, c.created_at",
    )
    .bind(thread_id)
    .bind(target_ordinal)
    .fetch_all(&mut **transaction)
    .await?;
    let mut paths = Vec::new();
    for row in &rows {
        let json: String = row.try_get("skipped_files_json")?;
        let skipped: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
        for path in skipped {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    Ok(paths)
}

/// Clear a thread's resumable provider session after a rollback invalidated it.
async fn clear_provider_session(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    now: i64,
) -> Result<(), CoreError> {
    sqlx::query(
        "UPDATE proj_threads SET provider_session_id = NULL, updated_at = ? WHERE thread_id = ?",
    )
    .bind(now)
    .bind(thread_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

/// Outcome for a restore probe that must not change anything until the paths are confirmed.
fn confirmation_outcome(thread_id: &str, affected: Vec<String>) -> Result<Outcome, CoreError> {
    let mut outcome = Outcome::accepted(thread_id);
    outcome.data = serde_json::to_value(CheckpointRestoreResult {
        confirmation_required: true,
        affected_skipped_files: affected,
        pre_rollback_checkpoint_id: None,
        rolled_back_turn_ids: Vec::new(),
    })?;
    Ok(outcome)
}

/// Rejection that preserves the wire classification of a failed Git operation.
fn port_rejection(thread_id: &str, error: crate::ports::PortError) -> Outcome {
    Outcome::rejected_with(thread_id, error.code, error.message)
}

async fn list_staged(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    target_turn_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let sql = format!(
        "SELECT {TURN_COLUMNS} FROM proj_turns \
         WHERE thread_id = ? AND status = 'queued' AND steer_when_ready_turn_id = ? \
         ORDER BY ordinal"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .bind(target_turn_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(turn_from_row).collect()
}

/// Turn staged messages that can no longer be steered into ordinary queued turns.
///
/// Each row loses its stage marker and takes the next dense queue position after the thread's
/// existing queued turns, so a message staged against a ready or finished turn can never stay
/// orphaned. The returned turns carry their demoted state for the events the caller emits.
async fn demote_staged(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    staged: Vec<Turn>,
) -> Result<Vec<Turn>, CoreError> {
    if staged.is_empty() {
        return Ok(Vec::new());
    }
    let mut position = next_queue_position(transaction, thread_id).await?;
    let mut demoted = Vec::with_capacity(staged.len());
    for mut turn in staged {
        sqlx::query(
            "UPDATE proj_turns SET status = 'queued', steer_when_ready_turn_id = NULL, \
             queue_position = ? WHERE turn_id = ?",
        )
        .bind(position)
        .bind(&turn.turn_id)
        .execute(&mut **transaction)
        .await?;
        turn.status = TurnStatus::Queued;
        turn.steer_when_ready_turn_id = None;
        turn.queue_position = Some(position);
        position += 1;
        demoted.push(turn);
    }
    Ok(demoted)
}

/// Next free queue position for an ordinary queued turn of the thread.
async fn next_queue_position(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<u32, CoreError> {
    let highest: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(queue_position), 0) FROM proj_turns \
         WHERE thread_id = ? AND status = 'queued' AND steer_when_ready_turn_id IS NULL",
    )
    .bind(thread_id)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(highest as u32 + 1)
}

async fn queued_ids(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<String>, CoreError> {
    let sql = "SELECT turn_id FROM proj_turns WHERE thread_id = ? AND status = 'queued' \
         ORDER BY queue_position IS NULL, queue_position, created_at"
        .to_string();
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in &rows {
        ids.push(row.try_get::<String, _>(0)?);
    }
    Ok(ids)
}

async fn auto_dequeue(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    now: i64,
) -> Result<Option<(Turn, Thread)>, CoreError> {
    let queued = list_staged_or_queue(transaction, thread_id).await?;
    let Some(mut next) = queued
        .into_iter()
        .find(|turn| turn.steer_when_ready_turn_id.is_none())
    else {
        return Ok(None);
    };
    sqlx::query(
        "UPDATE proj_turns SET status = 'preparing', queue_position = NULL WHERE turn_id = ?",
    )
    .bind(&next.turn_id)
    .execute(&mut **transaction)
    .await?;
    sqlx::query("UPDATE proj_threads SET status = 'preparing', updated_at = ? WHERE thread_id = ?")
        .bind(now)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
    next.status = TurnStatus::Preparing;
    next.queue_position = None;
    let Some(thread) = load_thread(transaction, thread_id).await? else {
        return Ok(None);
    };
    Ok(Some((next, thread)))
}

async fn list_staged_or_queue(
    transaction: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<Vec<Turn>, CoreError> {
    let sql = format!(
        "SELECT {TURN_COLUMNS} FROM proj_turns WHERE thread_id = ? AND status = 'queued' \
         ORDER BY queue_position IS NULL, queue_position, created_at"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_all(&mut **transaction)
        .await?;
    rows.iter().map(turn_from_row).collect()
}

async fn thread_cwd(
    transaction: &mut Transaction<'_, Sqlite>,
    thread: &Thread,
) -> Result<PathBuf, CoreError> {
    let path: Option<String> =
        sqlx::query_scalar("SELECT worktree_path FROM proj_workspaces WHERE workspace_id = ?")
            .bind(&thread.workspace_id)
            .fetch_optional(&mut **transaction)
            .await?;
    Ok(path
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".")))
}

/// Repository root a project's Git operations run in, read from its persisted row.
///
/// Git-side cleanup can run in a process that never created the worktree, so the path comes from the
/// same transaction that owns the checkpoint row rather than an in-memory registry.
async fn project_root(
    transaction: &mut Transaction<'_, Sqlite>,
    project_id: &str,
) -> Result<PathBuf, CoreError> {
    let root: Option<String> =
        sqlx::query_scalar("SELECT root_path FROM proj_projects WHERE project_id = ?")
            .bind(project_id)
            .fetch_optional(&mut **transaction)
            .await?;
    Ok(root.map(PathBuf::from).unwrap_or_default())
}

/// Build the timeline card describing one cross-provider handoff.
fn handoff_activity(
    thread_id: &str,
    turn_id: &str,
    handoff: &PreparedHandoff,
    now: i64,
) -> Activity {
    Activity {
        activity_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread_id.to_owned(),
        turn_id: Some(turn_id.to_owned()),
        kind: ActivityKind::Handoff,
        summary: format!(
            "portable handoff from `{}` to `{}`",
            handoff.previous_provider, handoff.next_provider
        ),
        payload: json!({
            "previous_provider": handoff.previous_provider,
            "next_provider": handoff.next_provider,
            "source": handoff.source.as_str(),
            "summary": handoff.summary,
        }),
        created_at: now,
    }
}

/// Outbox effect that derives a thread's title from its first message.
///
/// The thread's own provider is asked for a title with its fast model, bounded by the configured
/// generation timeout. A locked title skips the model entirely, and an unavailable or failing model
/// falls back to the derived first line.
struct GenTitleHandler {
    handle: tokio::runtime::Handle,
    storage: Storage,
    providers: Arc<dyn ProviderRegistry>,
    requests: mpsc::Sender<RuntimeRequest>,
    timeout: Duration,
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
struct CreateCheckpointHandler {
    handle: tokio::runtime::Handle,
    storage: Storage,
    ports: Arc<RuntimePorts>,
    requests: mpsc::Sender<RuntimeRequest>,
    max_file_bytes: u64,
    max_untracked: u64,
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
struct GcCheckpointsHandler {
    handle: tokio::runtime::Handle,
    storage: Storage,
    ports: Arc<RuntimePorts>,
    max_count: u64,
    max_age_days: u64,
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
struct SyncPullRequestsHandler {
    handle: tokio::runtime::Handle,
    storage: Storage,
    pull_requests: Arc<dyn PullRequestPort>,
    requests: mpsc::Sender<RuntimeRequest>,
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
