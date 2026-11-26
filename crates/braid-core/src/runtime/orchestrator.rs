//! Serial command runtime that owns every state change of a host.
//!
//! Commands enter through one bounded channel and are applied by a single actor, so a replay of the
//! same `command_id` can never interleave with its original execution. Each command commits its
//! receipt, its events and its projection updates in one SQLite transaction; only after that
//! commit does the actor publish the events, start or steer provider turns and schedule outbox
//! work. Provider events return through the same channel, which keeps persisted transitions and the
//! in-memory supervision of live turns on one ordered path.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::domain::{
    Activity, ActivityKind, Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome,
    ApprovalRequest, ApprovalStatus, ServerEvent, Thread, ThreadStatus, ToolCallProgress,
    ToolCallStatus, Turn, TurnStatus, UserMessage,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::ErrorBody;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, EventEnvelope, MessageSubmitParams,
    ThreadCreateParams, ThreadSubscribeResult,
};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Row, Sqlite, Transaction};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::ports::{NormalizedAgentEvent, ProviderRegistry, SteerInput};
use crate::runtime::approval_router::ApprovalRouter;
use crate::runtime::dispatch_policy::{self, ActiveTurn, DispatchRequest};
use crate::runtime::event_bus::{EventBus, thread_stream_id};
use crate::runtime::supervisor::ActiveRunSupervisor;
use crate::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use crate::runtime::{RuntimeConfig, RuntimeSink};
use crate::storage::{
    APPROVAL_COLUMNS, Storage, THREAD_COLUMNS, TURN_COLUMNS, approval_from_row, thread_from_row,
    turn_from_row,
};

/// Lease held by the runtime's own outbox worker.
const OUTBOX_LEASE: Duration = Duration::from_secs(30);
/// Characters kept from a thread's first message when deriving its title.
const TITLE_CHARS: usize = 60;
/// Retry budget of a title derivation.
const TITLE_RETRIES: u32 = 3;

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
                requests: tx.clone(),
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
            blobs,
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
        background.push(tokio::spawn(run_maintenance_loop(
            storage.clone(),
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
async fn run_maintenance_loop(
    storage: Storage,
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
        Ok(ThreadSubscribeResult {
            thread,
            turns,
            queued_turns,
            approvals: subscription.approvals,
            committed_seq: subscription.committed_seq,
            hot: subscription.hot,
            action_approvals,
            attachments,
        })
    }

    /// Claim and run at most one outbox effect, returning the type that was processed.
    pub async fn run_outbox_once(&self) -> Result<Option<String>, CoreError> {
        let Some(effect_id) = self.outbox.run_once(crate::now_ms()).await? else {
            return Ok(None);
        };
        self.storage.outbox_effect_type(&effect_id).await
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
        thread: Thread,
        turn: Box<Turn>,
        cwd: PathBuf,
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
}

/// Everything one transaction produced for a command.
struct Outcome {
    thread_id: String,
    events: Vec<(&'static str, ServerEvent)>,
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
}

/// The one loop that applies commands and provider events in arrival order.
struct Actor {
    storage: Storage,
    providers: Arc<dyn ProviderRegistry>,
    bus: Arc<EventBus>,
    router: Arc<ApprovalRouter>,
    supervisor: Arc<ActiveRunSupervisor>,
    outbox: OutboxWorker,
    blobs: BlobStore,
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
                    reply,
                } => {
                    let result = self.rename_thread(thread_id, title).await;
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
        if let Some(data) = self.storage.command_receipt(&command_id).await? {
            return Ok(CommandResponse {
                command_id,
                status: CommandStatus::AlreadyAccepted,
                data,
                error: None,
            });
        }

        let now = crate::now_ms();
        let mut transaction = self.storage.write_pool().begin().await?;
        let mut responded_approval: Option<String> = None;
        let mut outcome = match envelope.command {
            Command::ThreadCreate(params) => {
                self.plan_thread_create(&mut transaction, params, now)
                    .await?
            }
            Command::MessageSubmit(params) => {
                self.plan_message_submit(&mut transaction, params, now)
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
            // These commands are served by the transport that owns the connection.
            Command::SessionHello(_) | Command::ThreadSubscribe(_) | Command::Unknown => {
                not_handled_by_runtime()
            }
            // Workspace, checkpoint and Quick Action commands are owned by the runtime slice that
            // implements their lifecycle; until then they are rejected explicitly rather than
            // silently succeeding or being swallowed by a wildcard.
            Command::QueuedTurnEdit { .. }
            | Command::QueuedTurnReorder { .. }
            | Command::QueuedTurnPromoteToSteer { .. }
            | Command::WorkspaceMerge { .. }
            | Command::WorkspaceClean { .. }
            | Command::CheckpointRestore { .. }
            | Command::CheckpointUndoRestore { .. }
            | Command::QuickActionRun { .. }
            | Command::ActionApprovalRespond { .. } => not_handled_by_runtime(),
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
        let actions = std::mem::take(&mut outcome.actions);
        self.execute(actions).await;

        Ok(CommandResponse {
            command_id,
            status: outcome.status,
            data: outcome.data,
            error: outcome.error,
        })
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

    /// Persist a derived title as the thread projection, commit one update event and publish it.
    ///
    /// The reply is sent by the caller only after this returns, so a title change reaches the event
    /// stream before the effect that produced it is marked done.
    async fn rename_thread(&self, thread_id: String, title: String) -> Result<(), CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.write_pool().begin().await?;
        let mut thread = load_thread(&mut transaction, &thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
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

    async fn execute(&self, actions: Vec<Action>) {
        for action in actions {
            match action {
                Action::Dispatch { thread, turn, cwd } => {
                    if let Err(error) = self.supervisor.dispatch(&thread, &turn, cwd).await {
                        tracing::warn!(turn_id = %turn.turn_id, %error, "turn dispatch failed");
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
            }
        }
    }

    async fn plan_thread_create(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: ThreadCreateParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        let project: Option<String> =
            sqlx::query_scalar("SELECT project_id FROM proj_projects WHERE project_id = ?")
                .bind(&params.project_id)
                .fetch_optional(&mut **transaction)
                .await?;
        if project.is_none() {
            return Err(CoreError::InvalidInput(format!(
                "project `{}` does not exist",
                params.project_id
            )));
        }
        let workspace: Option<String> = sqlx::query_scalar(
            "SELECT workspace_id FROM proj_workspaces \
             WHERE project_id = ? AND kind = 'main' ORDER BY created_at LIMIT 1",
        )
        .bind(&params.project_id)
        .fetch_optional(&mut **transaction)
        .await?;
        let workspace_id = workspace
            .ok_or_else(|| CoreError::InvalidState("project has no main workspace".to_owned()))?;

        let thread = Thread {
            thread_id: uuid::Uuid::now_v7().to_string(),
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
        Ok(outcome)
    }

    async fn plan_message_submit(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        params: MessageSubmitParams,
        now: i64,
    ) -> Result<Outcome, CoreError> {
        if params.message.text.trim().is_empty() {
            return Ok(Outcome {
                thread_id: params.thread_id,
                events: Vec::new(),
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
        let thread = load_thread(transaction, &params.thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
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
        let first_turn = turns.is_empty();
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
                outcome.actions.push(Action::Dispatch {
                    thread: thread_after.clone(),
                    turn: Box::new(turn.clone()),
                    cwd,
                });
                if first_turn {
                    // The follow-up work commits with the turn that schedules it, so a crash cannot
                    // persist one without the other.
                    self.outbox
                        .enqueue_in_tx(
                            transaction,
                            "gen_title",
                            Some(&thread.thread_id),
                            json!({
                                "thread_id": thread.thread_id.clone(),
                                "text": params.message.text.clone(),
                            }),
                            TITLE_RETRIES,
                        )
                        .await?;
                }
                outcome.data = json!({
                    "dispatch": "start_immediately",
                    "turn_id": turn.turn_id,
                    "queued_turn_id": Value::Null,
                });
            }
            dispatch_policy::DispatchDecision::SteerActive { target_turn_id } => {
                outcome.actions.push(Action::Steer {
                    turn_id: target_turn_id.clone(),
                    input: SteerInput {
                        text: params.message.text.clone(),
                        attachments: params.message.attachments.clone(),
                        resolved_attachments: Vec::new(),
                    },
                });
                outcome.data = json!({
                    "dispatch": "steer_active",
                    "turn_id": target_turn_id,
                    "queued_turn_id": Value::Null,
                });
            }
            dispatch_policy::DispatchDecision::StageForReady { target_turn_id } => {
                let turn = build_turn(
                    &thread.thread_id,
                    ordinal,
                    TurnStatus::Queued,
                    None,
                    Some(target_turn_id.clone()),
                    provider,
                    model,
                    effort,
                    params.message.clone(),
                    now,
                );
                insert_turn(transaction, &turn).await?;
                outcome.events.push((
                    "turn_queued",
                    ServerEvent::TurnQueued { turn: turn.clone() },
                ));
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
                    params.message.clone(),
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
                outcome.actions.push(Action::Cancel {
                    turn_id: cancelled.turn_id,
                });
                outcome.actions.push(Action::Dispatch {
                    thread: thread_after.clone(),
                    turn: Box::new(turn.clone()),
                    cwd,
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
                    thread: thread_after,
                    turn: Box::new(next),
                    cwd,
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
        load_thread(transaction, thread_id)
            .await?
            .ok_or(CoreError::NotFound)?;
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
            outcome.actions.push(Action::Dispatch {
                thread: thread_after,
                turn: Box::new(next),
                cwd,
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

        let kind = approval.kind;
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
        let mut outcome = Outcome::accepted(approval.thread_id.clone());
        outcome.events.push((
            "approval_resolved",
            ServerEvent::ApprovalResolved { approval },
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
                input: _,
            } => {
                self.agent_tool_started(&thread_id, &turn_id, tool_call_id, name, now)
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
            } => {
                self.agent_tool_completed(
                    &thread_id,
                    &turn_id,
                    tool_call_id,
                    status,
                    output_preview,
                    now,
                )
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
            actions.push(Action::Steer {
                turn_id: turn_id.clone(),
                input: SteerInput {
                    text: promoted.user_message.text.clone(),
                    attachments: promoted.user_message.attachments.clone(),
                    resolved_attachments: Vec::new(),
                },
            });
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn: promoted }));
        }
        let demoted = demote_staged(&mut transaction, &thread_id, staged_turns.collect()).await?;
        for turn in demoted {
            events.push(("turn_updated", ServerEvent::TurnUpdated { turn }));
        }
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
        now: i64,
    ) -> Result<(), CoreError> {
        if let Some(buffer) = self.bus.buffer_for(thread_id) {
            let mut guard = buffer.lock().await;
            guard.tool_started(&tool_call_id, &name);
        }
        let progress = ToolCallProgress {
            tool_call_id,
            name,
            status: ToolCallStatus::Running,
            output_preview: None,
            blob_sha256: None,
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
        status: ToolCallStatus,
        output_preview: Option<String>,
        now: i64,
    ) -> Result<(), CoreError> {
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
            guard.tool_completed(&tool_call_id, status);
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
        let mut events = vec![(
            "turn_completed",
            ServerEvent::TurnCompleted { turn: completed },
        )];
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
                thread: thread_after,
                turn: Box::new(promoted),
                cwd,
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
                actions.push(Action::Dispatch {
                    thread: thread_after,
                    turn: Box::new(next),
                    cwd,
                });
            } else {
                sqlx::query(
                    "UPDATE proj_threads SET status = 'idle', updated_at = ? WHERE thread_id = ?",
                )
                .bind(now)
                .bind(&thread_id)
                .execute(&mut *transaction)
                .await?;
            }
        } else {
            sqlx::query(
                "UPDATE proj_threads SET status = 'idle', updated_at = ? WHERE thread_id = ?",
            )
            .bind(now)
            .bind(&thread_id)
            .execute(&mut *transaction)
            .await?;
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

/// Rejection returned by a command this runtime build does not execute.
fn not_handled_by_runtime() -> Outcome {
    Outcome {
        thread_id: String::new(),
        events: Vec::new(),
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
          updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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

/// Derives a thread title from the first line of its first message.
fn derive_title(text: &str) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    let title: String = first.chars().take(TITLE_CHARS).collect();
    if title.is_empty() {
        "New thread".to_owned()
    } else {
        title
    }
}

/// Outbox effect that turns a thread's first message into its title.
struct GenTitleHandler {
    handle: tokio::runtime::Handle,
    requests: mpsc::Sender<RuntimeRequest>,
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
            .unwrap_or_default();
        let title = derive_title(text);
        let requests = self.requests.clone();
        // The actor owns the projection write, the committed event and its broadcast, so the
        // handler only asks for the rename and waits for that transaction to finish.
        self.handle.block_on(async move {
            let (reply, response) = oneshot::channel();
            requests
                .send(RuntimeRequest::RenameThread {
                    thread_id,
                    title,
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
