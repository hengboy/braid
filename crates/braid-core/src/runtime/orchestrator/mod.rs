//! Serial command runtime that owns every state change of a host.
//!
//! Commands enter through one bounded channel and are applied by a single actor, so a replay of the
//! same `command_id` can never interleave with its original execution. Each command commits its
//! receipt, its events and its projection updates in one SQLite transaction; only after that
//! commit does the actor publish the events, start or steer provider turns and schedule outbox
//! work. Provider events return through the same channel, which keeps persisted transitions and the
//! in-memory supervision of live turns on one ordered path.

use crate::sync::MutexRecovery;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::agent_team::{
    AgentTeamWorkerDecision, AgentTeamWorkerEvent, AgentTeamWorkerStatus, AgentTeamWorkerSummary,
};
use braid_protocol::domain::{
    ActionApprovalOutcome, ActionApprovalRespondResult, ActionApprovalStatus, Activity,
    ActivityKind, Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest,
    ApprovalStatus, BackgroundTaskClass, BackgroundTaskKind, BackgroundTaskSource,
    BackgroundTaskStatus, BackgroundTaskSummary, BackgroundTaskWakePolicy, CheckpointKind,
    CheckpointRecord, CheckpointRestoreResult, CheckpointUndoResult, ContextCompactionPayload,
    MergeConflict, PromoteDispatchOutcome, PromoteToSteerResult, QueueReorderResult,
    QuickActionCommand, QuickActionRunResult, QuickActionTrustStatus, RestoreMode, ServerEvent,
    SubagentCapabilities, SubagentItem, SubagentItemKind, SubagentRun, SubagentStatus, Thread,
    ThreadStatus, ThreadTeamMode, ToolCallMetadata, ToolCallProgress, ToolCallStatus, TrustWarning,
    Turn, TurnOrigin, TurnStatus, UserMessage, Workspace, WorkspaceCleanResult,
    WorkspaceCommitResult, WorkspaceFinishResult, WorkspaceKind, WorkspaceMergeResult,
    WorkspaceMode, WorkspacePushResult, WorkspaceReopenResult, WorkspaceSetupGate, WorkspaceStatus,
    WorktreeSetupAction, WorktreeSetupPayload, WorktreeSetupStartup, WorktreeSetupStatus,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{ErrorBody, PullRequestRecord, TextGenerationSource};
use braid_protocol::rpc::{
    AgentTeamWorkerSpawnParams, Command, CommandEnvelope, CommandResponse, CommandStatus,
    EventEnvelope, MessageSubmitParams, SubagentHistoryResult, ThreadCreateParams,
    ThreadPromoteToOrchestratorParams, ThreadPromoteToOrchestratorResult, ThreadSetTeamModeParams,
    ThreadSetTeamModeResult, ThreadSubscribeResult,
};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Row, Sqlite, Transaction};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinSet;

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::ports::{
    AdapterError, CheckpointDeletion, CheckpointRequest, CheckpointRestoreRequest,
    CheckpointSnapshot, GitWorkspacePort, LightweightKind, LightweightRequest,
    NormalizedAgentEvent, PortError, ProviderAdapter, ProviderRegistry, PullRequestPort,
    PullRequestSyncRequest, QuickActionSpawnRequest, SteerInput, WorktreeBootstrapOutcome,
    WorktreeBootstrapRequest, WorktreeRenameOutcome, WorktreeRenameRequest, WorktreeReopenRequest,
    WorktreeRequest, worktree_lock_reason,
};
use crate::runtime::approval_router::ApprovalRouter;
use crate::runtime::background_tasks::{self, TaskCandidate};
use crate::runtime::dispatch_policy::{self, ActiveTurn, DispatchRequest};
use crate::runtime::event_bus::{EventBus, thread_stream_id};
use crate::runtime::handoff;
use crate::runtime::hooks::{
    HookEvent, HookEventKind, HookRegistry, HookSpec, HookTrackerView, RunHookHandler, hooks_path,
};
use crate::runtime::hot_buffer::TerminalSealMode;
use crate::runtime::subagents::{self, SubagentCursor};
use crate::runtime::supervisor::{
    ActiveRunSupervisor, QuestionSubmission, ReconcileReport, question_submission,
};
use crate::runtime::tool_activity::classify;
use crate::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use crate::runtime::{HandoffPlan, RuntimeConfig, RuntimePorts, RuntimeSink, SettledHandoff};
use crate::storage::{
    ACTION_APPROVAL_COLUMNS, APPROVAL_COLUMNS, ActionApprovalRecord, AttachmentRecord,
    CHECKPOINT_COLUMNS, Storage, THREAD_COLUMNS, TURN_COLUMNS, WORKSPACE_COLUMNS,
    action_approval_from_row, action_approval_to_wire, approval_from_row, checkpoint_from_row,
    thread_from_row, turn_from_row, workspace_from_row,
};
use crate::trust::{
    canonical_sha256, parse_workspace_config, validate_action_cwd, workspace_config_path,
};
use crate::worktree_naming::{
    branch_name_prompt, is_placeholder_branch_name, normalize_branch_name,
};

mod agents;
mod effects;
mod support;
use effects::*;
use support::*;

mod agent_team;
mod agent_team_playbooks;
mod agent_team_worker_turns;
mod approvals;
mod fork;
mod leader_tool_policy;
mod messages;
mod projects;
mod quick_actions;
mod review_notes;
mod subscriptions;
mod threads;
mod workspaces;

/// Lease held by the runtime's own outbox worker.
const OUTBOX_LEASE: Duration = Duration::from_secs(30);

/// Most hook effects the dedicated hook outbox runs at the same time.
const HOOK_OUTBOX_CONCURRENCY: usize = 4;

/// Placeholder every thread carries until a provider reports or generates a title.
pub(crate) const NEW_THREAD_TITLE: &str = "New Thread";
/// Retry budget of a title generation.
const TITLE_RETRIES: u32 = 3;
/// Retry budget of a generated worktree branch name.
const BRANCH_NAME_RETRIES: u32 = 2;
/// Retry budget of one pull request stack refresh.
const PR_SYNC_RETRIES: u32 = 3;
/// Completed turns of prior context a portable handoff carries.
const HANDOFF_CONTEXT_TURNS: u32 = 6;

/// Remove one thread's temporary session documents, ignoring a directory that never existed.
pub(super) async fn remove_thread_session_documents(data_dir: &Path, thread_id: &str) {
    let directory = crate::storage::session_documents_thread_directory(data_dir, thread_id);
    match tokio::fs::remove_dir_all(&directory).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(
                %thread_id,
                path = %directory.display(),
                %error,
                "removing a thread's session documents failed"
            );
        }
    }
}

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
        supervisor.set_max_provider_processes(
            usize::try_from(config.max_provider_processes).unwrap_or(usize::MAX),
        );
        if let Some(handle) = config.cli_env.clone() {
            supervisor.set_cli_env(handle);
        }
        supervisor.set_proxy_env(config.proxy_env.clone());

        let outbox = OutboxWorker::new(storage.clone(), OUTBOX_LEASE);
        outbox.register(
            "gen_title",
            Arc::new(GenTitleHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                requests: tx.clone(),
            }),
        );
        outbox.register(
            "gen_branch_name",
            Arc::new(GenBranchNameHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                requests: tx.clone(),
                providers: providers.clone(),
                timeout: config.lightweight_generation_timeout,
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
        )
        .with_proxy_env(config.proxy_env.clone());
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
            requests: tx.clone(),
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
            host_id: config.host_id.clone(),
            resume_semaphore: Arc::new(tokio::sync::Semaphore::new(
                config.resume_max_concurrency.max(1),
            )),
            resume_budget: config.resume_budget,
            resume_tasks: std::sync::Mutex::new(Vec::new()),
            background_task_updates: std::sync::Mutex::new(HashMap::new()),
            provider_managed_tasks: std::sync::Mutex::new(HashMap::new()),
            pending_background_jobs: std::sync::Mutex::new(HashMap::new()),
            internal_hooks: InternalHookRegistry::default(),
            pending_provider_wakes: std::sync::Mutex::new(HashMap::new()),
            tool_progress_updates: std::sync::Mutex::new(HashMap::new()),
            active_turns: std::sync::Mutex::new(HashMap::new()),
            worker_turn_states: std::sync::Mutex::new(HashMap::new()),
            operation_reservations: std::sync::Mutex::new(HashMap::new()),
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
        background.push(tokio::spawn(run_hook_outbox_loop(
            hook_outbox.clone(),
            config.outbox_poll_interval,
            stop_rx.clone(),
        )));
        background.push(tokio::spawn(run_maintenance_loop(
            storage.clone(),
            outbox.clone(),
            config.maintenance_interval,
            config.events_retention_days,
            stop_rx.clone(),
        )));
        background.push(tokio::spawn(run_metrics_loop(stop_rx)));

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
        self.handles.lock_or_recover().push(handle);
    }

    /// Signal both loops and wait for each to finish.
    ///
    /// Shutdown calls this only after the actor has replied, so a loop that is finishing an effect
    /// can still reach the actor instead of racing its stop.
    async fn stop(&self) {
        let _ = self.stop.send(true);
        let handles = std::mem::take(&mut *self.handles.lock_or_recover());
        for handle in handles {
            let _ = handle.await;
        }
    }
}

/// Poll the outbox on a fixed cadence, or immediately when its producer wakes it.
///
/// Only the hook outbox is woken on enqueue, so the main outbox keeps its periodic polling
/// semantics while an empty poll stays the steady state and only a failed pass is reported.
async fn run_outbox_loop(
    outbox: OutboxWorker,
    interval: Duration,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let wake = outbox.wake_signal();
    let mut ticker = tokio::time::interval(interval.max(Duration::from_millis(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = wake.notified() => {}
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

/// Run hook effects with bounded concurrency while keeping one hook id serial.
///
/// A hook id has at most one claimed effect at a time, so one hook observes events in outbox order
/// (`created_at`, `effect_id`); distinct hook ids run concurrently, so a slow or timed-out command
/// never delays another hook. The loop drains on the enqueue wake signal instead of waiting for the
/// next poll interval, and the dedicated worker keeps both away from the serial actor and the
/// built-in subscribers.
async fn run_hook_outbox_loop(
    outbox: OutboxWorker,
    interval: Duration,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let wake = outbox.wake_signal();
    let mut ticker = tokio::time::interval(interval.max(Duration::from_millis(1)));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut in_flight = JoinSet::new();
    let mut busy: HashSet<String> = HashSet::new();
    let mut task_hooks: HashMap<tokio::task::Id, String> = HashMap::new();
    let mut stopping = false;
    while !stopping {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = wake.notified() => {}
            _ = stop.changed() => stopping = true,
            Some(joined) = in_flight.join_next_with_id(), if !in_flight.is_empty() => {
                handle_hook_completion(&mut busy, &mut task_hooks, joined);
            }
        }
        if stopping || *stop.borrow() {
            break;
        }
        while in_flight.len() < HOOK_OUTBOX_CONCURRENCY {
            let excluded: Vec<String> = busy.iter().map(|id| format!("{id}:")).collect();
            match outbox.claim_excluding(crate::now_ms(), &excluded).await {
                Ok(Some(claimed)) => {
                    let hook_id = hook_id_from_payload(&claimed.payload_json);
                    busy.insert(hook_id.clone());
                    let worker = outbox.clone();
                    let task_hook_id = hook_id.clone();
                    let abort = in_flight.spawn(async move {
                        let result = worker.execute_claimed(claimed).await;
                        (hook_id, result)
                    });
                    task_hooks.insert(abort.id(), task_hook_id);
                }
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "background hook outbox pass failed");
                    break;
                }
            }
        }
    }
    // Let claimed effects finish their terminal write before shutdown returns, matching the serial
    // loop's guarantee that an in-flight effect can still complete.
    while let Some(joined) = in_flight.join_next_with_id().await {
        handle_hook_completion(&mut busy, &mut task_hooks, joined);
    }
}

type HookCompletion = (tokio::task::Id, (String, Result<(), CoreError>));

fn handle_hook_completion(
    busy: &mut HashSet<String>,
    task_hooks: &mut HashMap<tokio::task::Id, String>,
    joined: Result<HookCompletion, tokio::task::JoinError>,
) {
    match joined {
        Ok((task_id, (hook_id, result))) => {
            task_hooks.remove(&task_id);
            busy.remove(&hook_id);
            if let Err(error) = result {
                tracing::warn!(%error, "hook outbox pass failed");
            }
        }
        Err(error) => {
            // A panicked task never returns its hook id, so recover it from the task map; leaving
            // the id in `busy` would permanently block every later effect of that hook.
            if let Some(hook_id) = task_hooks.remove(&error.id()) {
                busy.remove(&hook_id);
            }
            tracing::warn!(%error, "hook outbox task panicked");
        }
    }
}

fn hook_id_from_payload(payload_json: &str) -> String {
    serde_json::from_str::<Value>(payload_json)
        .ok()
        .and_then(|payload| {
            payload
                .get("hook_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

/// Run the storage maintenance pass on a fixed cadence until the runtime stops.
///
/// Each pass also schedules checkpoint collection; the outbox deduplicates the pending effect so a
/// slow collection cannot accumulate behind the maintenance timer.
async fn run_maintenance_loop(
    storage: Storage,
    outbox: OutboxWorker,
    interval: Duration,
    events_retention_days: u64,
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
        match storage
            .maintenance_with_event_retention_days(events_retention_days)
            .await
        {
            Ok(report) => tracing::info!(
                receipts_purged = report.receipts_purged,
                attachments_purged = report.attachments_purged,
                blobs_purged = report.blobs_purged,
                temp_files_purged = report.temp_files_purged,
                streaming_events_purged = report.streaming_events_purged,
                events_purged = report.events_purged,
                subagent_items_purged = report.subagent_items_purged,
                "background storage maintenance completed"
            ),
            Err(error) => tracing::warn!(%error, "background storage maintenance failed"),
        }
        if let Err(error) = outbox
            .enqueue("gc_checkpoints", Some("periodic"), json!({}), 3)
            .await
        {
            tracing::warn!(%error, "periodic checkpoint collection could not be scheduled");
        }
    }
}

/// Spacing of the structured runtime metric summary log.
const METRICS_LOG_INTERVAL: Duration = Duration::from_secs(60);

/// Emit one structured metric summary line every minute until the runtime stops.
async fn run_metrics_loop(mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + METRICS_LOG_INTERVAL,
        METRICS_LOG_INTERVAL,
    );
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            _ = stop.changed() => break,
        }
        if *stop.borrow() {
            break;
        }
        let metrics = crate::metrics::global().snapshot();
        tracing::info!(
            actor_command_wait_p50_ms = metrics.actor_command_wait_ms.p50_ms,
            actor_command_wait_p95_ms = metrics.actor_command_wait_ms.p95_ms,
            actor_command_wait_p99_ms = metrics.actor_command_wait_ms.p99_ms,
            actor_queue_depth = metrics.actor_queue_depth,
            delta_sql_queries = metrics.delta_sql_queries,
            persist_tx_count = metrics.persist_tx_count,
            blob_bytes_written = metrics.blob_bytes_written,
            blob_write_amplification = metrics.blob_write_amplification,
            provider_processes = metrics.provider_processes,
            subscribe_p50_ms = metrics.subscribe_ms.p50_ms,
            subscribe_p95_ms = metrics.subscribe_ms.p95_ms,
            subscribe_p99_ms = metrics.subscribe_ms.p99_ms,
            ws_frames_out = metrics.ws_frames_out,
            delta_frames_merged = metrics.delta_frames_merged,
            "runtime metrics summary"
        );
    }
}

/// Whether an Agent Team child run already reached a terminal lifecycle state.
pub(crate) fn agent_team_worker_is_terminal(status: AgentTeamWorkerStatus) -> bool {
    matches!(
        status,
        AgentTeamWorkerStatus::Completed
            | AgentTeamWorkerStatus::Failed
            | AgentTeamWorkerStatus::Cancelled
            | AgentTeamWorkerStatus::Interrupted
    )
}

/// Parameters for submitting a structured Plan Artifact to an orchestrator-delivery run.
pub struct SubmitOrchestratorPlanRequest {
    pub thread_id: String,
    pub playbook_run_id: Option<String>,
    pub artifact_id: Option<String>,
    pub title: Option<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub directions: Vec<braid_protocol::agent_team::AgentTeamPlanDirection>,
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
        self.submit_with_caller(envelope, None).await
    }

    /// Apply one command issued by an Agent Team child run through a scoped surface.
    pub async fn submit_with_caller(
        &self,
        envelope: CommandEnvelope,
        caller_run_id: Option<String>,
    ) -> Result<CommandResponse, CoreError> {
        // A subscription is a read-only snapshot, so it is served outside the serial actor loop
        // and never records a receipt.
        if let Command::ThreadSubscribe(params) = &envelope.command {
            let snapshot = subscriptions::subscribe_snapshot(
                &self.storage,
                &self.bus,
                &params.thread_id,
                params.last_seq,
                subscriptions::clamp_turn_limit(params.limit),
            )
            .await?;
            return Ok(CommandResponse {
                command_id: envelope.command_id,
                status: CommandStatus::Accepted,
                data: serde_json::to_value(snapshot)?,
                error: None,
            });
        }
        let (reply, response) = oneshot::channel();
        crate::metrics::global().record_actor_command_enqueued();
        let queued_at = std::time::Instant::now();
        if self
            .tx
            .send(RuntimeRequest::Command {
                envelope,
                caller_run_id,
                reply,
                queued_at,
            })
            .await
            .is_err()
        {
            crate::metrics::global().record_actor_command_dequeued();
            return Err(CoreError::InvalidState(
                "runtime is not accepting commands".to_owned(),
            ));
        }
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Spawn Agent Team workers on behalf of a delegating worker, or the lead when `None`.
    pub async fn spawn_agent_team_workers_for_caller(
        &self,
        params: AgentTeamWorkerSpawnParams,
        caller_worker_id: Option<String>,
    ) -> Result<CommandResponse, CoreError> {
        self.submit_with_caller(
            CommandEnvelope {
                command_id: uuid::Uuid::now_v7().to_string(),
                command: Command::AgentTeamWorkerSpawn(params),
            },
            caller_worker_id,
        )
        .await
    }

    /// List Agent Team workers, restricted to the direct children of `caller_worker_id` when set.
    pub async fn list_agent_team_workers_scoped(
        &self,
        thread_id: &str,
        caller_worker_id: Option<&str>,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        match caller_worker_id {
            Some(parent_worker_id) => {
                self.storage
                    .list_agent_team_child_workers(thread_id, parent_worker_id)
                    .await
            }
            None => self.storage.list_agent_team_workers(thread_id).await,
        }
    }

    /// Read one Agent Team worker, returning `None` outside the caller's scoped subtree.
    pub async fn get_agent_team_worker_scoped(
        &self,
        thread_id: &str,
        worker_id: &str,
        caller_worker_id: Option<&str>,
    ) -> Result<Option<AgentTeamWorkerSummary>, CoreError> {
        let Some(worker) = self.storage.get_agent_team_worker(worker_id).await? else {
            return Ok(None);
        };
        if worker.parent_thread_id != thread_id {
            return Ok(None);
        }
        if let Some(parent_worker_id) = caller_worker_id
            && worker.parent_worker_id.as_deref() != Some(parent_worker_id)
        {
            return Ok(None);
        }
        Ok(Some(worker))
    }

    /// Wait until every named Agent Team worker reached a terminal state.
    pub async fn wait_agent_team_workers(
        &self,
        thread_id: &str,
        worker_ids: &[String],
        timeout: Duration,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        self.wait_agent_team_workers_scoped(thread_id, worker_ids, None, timeout)
            .await
    }

    /// Wait for workers restricted to the caller's direct subtree when `caller_worker_id` is set.
    ///
    /// Terminal results consumed by the wait are marked `consumed_by_wait` and
    /// `summarized_to_lead` so a repeated terminal projection cannot emit a duplicate wake.
    pub async fn wait_agent_team_workers_scoped(
        &self,
        thread_id: &str,
        worker_ids: &[String],
        caller_worker_id: Option<&str>,
        timeout: Duration,
    ) -> Result<Vec<AgentTeamWorkerSummary>, CoreError> {
        if worker_ids.is_empty() {
            return Ok(Vec::new());
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let mut workers = Vec::with_capacity(worker_ids.len());
            let mut all_terminal = true;
            let mut any_waiting_decision = false;
            for worker_id in worker_ids {
                let mut worker = self
                    .get_agent_team_worker_scoped(thread_id, worker_id, caller_worker_id)
                    .await?
                    .ok_or(CoreError::NotFound)?;
                let terminal = agent_team_worker_is_terminal(worker.status);
                if !terminal {
                    all_terminal = false;
                }
                if worker.status == AgentTeamWorkerStatus::WaitingDecision {
                    any_waiting_decision = true;
                }
                let need_consumed = terminal && !worker.consumed_by_wait;
                let need_summarized = terminal && !worker.summarized_to_lead;
                if need_consumed || need_summarized {
                    if let Some(updated) = self
                        .storage
                        .update_agent_team_worker(
                            worker_id,
                            &crate::storage::AgentTeamWorkerPatch {
                                consumed_by_wait: Some(true),
                                summarized_to_lead: need_summarized.then_some(true),
                                ..crate::storage::AgentTeamWorkerPatch::default()
                            },
                        )
                        .await?
                    {
                        worker = updated;
                    } else {
                        worker.consumed_by_wait = true;
                        if need_summarized {
                            worker.summarized_to_lead = true;
                        }
                    }
                }
                workers.push(worker);
            }
            if all_terminal || any_waiting_decision {
                return Ok(workers);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(CoreError::InvalidState(
                    "timed out waiting for Agent Team workers".to_owned(),
                ));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Record one progress event for an active Agent Team worker.
    pub async fn report_agent_team_worker_progress(
        &self,
        worker_id: &str,
        summary: &str,
        percent: Option<u32>,
    ) -> Result<(AgentTeamWorkerSummary, AgentTeamWorkerEvent), CoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::AgentTeamReportProgress {
                worker_id: worker_id.to_owned(),
                summary: summary.to_owned(),
                percent,
                reply,
            })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting requests".to_owned()))?;
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Record one escalation decision request for an active Agent Team worker.
    pub async fn request_agent_team_worker_decision(
        &self,
        worker_id: &str,
        question: &str,
        options: Vec<String>,
        recommended_option: Option<String>,
        impact: Option<String>,
    ) -> Result<(AgentTeamWorkerSummary, AgentTeamWorkerDecision), CoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::AgentTeamRequestDecision {
                worker_id: worker_id.to_owned(),
                question: question.to_owned(),
                options,
                recommended_option,
                impact,
                reply,
            })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting requests".to_owned()))?;
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Reply to one Agent Team worker by worker id, short id or `<agent>/<direction>`.
    pub async fn reply_agent_team_worker(
        &self,
        thread_id: String,
        target: String,
        message: String,
        decision_id: Option<String>,
        caller_run_id: Option<String>,
        answered_by_leader: bool,
    ) -> Result<Value, CoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::AgentTeamReplyWorker {
                thread_id,
                target,
                message,
                decision_id,
                caller_run_id,
                answered_by_leader,
                reply,
            })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting requests".to_owned()))?;
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Submit a Plan Artifact for the active orchestrator-delivery plan gate.
    pub async fn submit_orchestrator_plan(
        &self,
        request: SubmitOrchestratorPlanRequest,
    ) -> Result<Value, CoreError> {
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::AgentTeamSubmitPlan { request, reply })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting requests".to_owned()))?;
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Broadcast a plugin runtime revision change to every subscriber.
    pub fn publish_plugins_changed(&self, revision: u64, reason: impl Into<String>) {
        self.bus.publish_plugins_changed(revision, reason);
    }

    /// Live stream of committed and transient events.
    pub fn events(&self) -> broadcast::Receiver<EventEnvelope> {
        self.bus.subscribe_raw()
    }

    /// In-process stream of derived hook events for built-in consumers.
    ///
    /// Bounded and non-blocking: a slow or dropped subscriber never delays the actor, a command
    /// transaction or the outbox.
    pub fn subscribe_hook_events(&self) -> broadcast::Receiver<HookEvent> {
        self.hooks.subscribe_events()
    }

    /// Snapshot of the external hook specs currently active on this host.
    pub fn hook_specs(&self) -> Vec<HookSpec> {
        self.hooks.specs()
    }

    /// Path of the single hook configuration file backing this host.
    pub fn hooks_path(&self) -> std::path::PathBuf {
        hooks_path(self.hooks.data_dir())
    }

    /// Re-read the hook configuration file, validate it and hot-replace the active specs.
    ///
    /// The shared registry keeps its transition tracker, subscription channel and proxy
    /// environment. A read, parse or validation failure leaves the active specs untouched.
    pub fn reload_hooks_from_file(&self) -> Result<Vec<HookSpec>, CoreError> {
        self.hooks.reload_file(&self.hooks_path())
    }

    /// Validate one candidate hooks document, atomically write it and hot-replace the active specs.
    ///
    /// An invalid document or failed write leaves both the previous file and active specs intact.
    pub fn write_hooks_and_reload(&self, contents: &str) -> Result<Vec<HookSpec>, CoreError> {
        self.hooks.write_and_replace(&self.hooks_path(), contents)
    }

    /// Publish one directly sourced host event through the single observer path.
    ///
    /// The provider-catalog forwarder, the remote-host list and the browser service never pass
    /// through a committed actor transaction. This entry keeps their wire frame unchanged, derives
    /// hook events, enqueues matching external hooks as detached effects and publishes built-in
    /// subscribers. An enqueue failure is logged and never propagates back to the source.
    pub async fn publish_observer_event(&self, stream_id: &str, event: ServerEvent) {
        self.bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: stream_id.to_owned(),
            event: event.clone(),
            hook_event_id: None,
        });
        if let Err(error) = self
            .hooks
            .enqueue_detached(&self.hook_outbox, &event, crate::now_ms())
            .await
        {
            tracing::warn!(%error, stream_id, "direct hook event could not be enqueued");
        }
    }

    /// Attach a receiver and snapshot a thread without missing or duplicating a frame.
    pub async fn subscribe_thread(
        &self,
        thread_id: &str,
        last_seq: i64,
    ) -> Result<ThreadSubscribeResult, CoreError> {
        subscriptions::subscribe_snapshot(&self.storage, &self.bus, thread_id, last_seq, None).await
    }

    /// Claim and run at most one outbox effect, returning the type that was processed.
    pub async fn run_outbox_once(&self) -> Result<Option<String>, CoreError> {
        let Some(effect_id) = self.outbox.run_once(crate::now_ms()).await? else {
            return Ok(None);
        };
        self.storage.outbox_effect_type(&effect_id).await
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
                &format!("workspace:{workspace_id}:changes:committed:{head}"),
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
                &format!("workspace:{workspace_id}:changes:pushed:{head}"),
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

    /// Register one host-owned preview service as a background task of `thread_id`.
    ///
    /// The task uses a synthetic `host-service:<task_id>` turn identifier, never wakes the thread
    /// and is written through the serial actor so its committed update is published in order.
    pub async fn register_host_service_task(
        &self,
        thread_id: String,
        title: String,
        service_url: String,
    ) -> Result<BackgroundTaskSummary, CoreError> {
        let (reply, response) = oneshot::channel();
        if self
            .tx
            .send(RuntimeRequest::RegisterHostServiceTask {
                thread_id,
                title,
                service_url,
                reply,
            })
            .await
            .is_err()
        {
            return Err(CoreError::InvalidState(
                "runtime is not accepting commands".to_owned(),
            ));
        }
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Arm one one-shot completion wake hook for the next background task of `turn_id`.
    ///
    /// The turn must exist, belong to `thread_id` and still be non-terminal; the hook expires
    /// unbound when that turn reaches a terminal state.
    pub async fn register_background_task_notify_hook(
        &self,
        thread_id: String,
        turn_id: String,
    ) -> Result<(), CoreError> {
        let (reply, response) = oneshot::channel();
        if self
            .tx
            .send(RuntimeRequest::RegisterBackgroundTaskNotifyHook {
                thread_id,
                turn_id,
                reply,
            })
            .await
            .is_err()
        {
            return Err(CoreError::InvalidState(
                "runtime is not accepting commands".to_owned(),
            ));
        }
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
    }

    /// Converge one host-owned preview service task to `Completed` or `Cancelled`.
    ///
    /// Finishing an already terminal task is a no-op that returns `Ok(None)` without publishing a
    /// second event.
    pub async fn finish_host_service_task(
        &self,
        task_id: String,
        status: BackgroundTaskStatus,
    ) -> Result<Option<BackgroundTaskSummary>, CoreError> {
        let (reply, response) = oneshot::channel();
        if self
            .tx
            .send(RuntimeRequest::FinishHostServiceTask {
                task_id,
                status,
                reply,
            })
            .await
            .is_err()
        {
            return Err(CoreError::InvalidState(
                "runtime is not accepting commands".to_owned(),
            ));
        }
        response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))?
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
        let report = ActiveRunSupervisor::reconcile_startup_with_hooks(
            &self.storage,
            &self.bus,
            &self.hooks,
            &self.hook_outbox,
        )
        .await?;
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
        if !report.armed_closed_tasks.is_empty() {
            let (reply, response) = oneshot::channel();
            self.tx
                .send(RuntimeRequest::NotifyClosedBackgroundTasks {
                    tasks: report.armed_closed_tasks.clone(),
                    reply,
                })
                .await
                .map_err(|_| {
                    CoreError::InvalidState("runtime is not accepting commands".to_owned())
                })?;
            response.await.map_err(|_| {
                CoreError::InvalidState("runtime stopped before replying".to_owned())
            })??;
        }
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::RecoverSetupGates { reply })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting commands".to_owned()))?;
        let recovered = response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))??;
        if recovered > 0 {
            tracing::info!(
                workspaces = recovered,
                "released waiting setup gates left by a previous host process"
            );
        }
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::NormalizeQueuedThreads { reply })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting commands".to_owned()))?;
        let drained = response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))??;
        tracing::info!(
            threads = drained,
            "dispatched legacy idle threads with unheld queued turns"
        );
        let (reply, response) = oneshot::channel();
        self.tx
            .send(RuntimeRequest::ScheduleQueuedAgentTeamRuns { reply })
            .await
            .map_err(|_| CoreError::InvalidState("runtime is not accepting commands".to_owned()))?;
        let scheduled = response
            .await
            .map_err(|_| CoreError::InvalidState("runtime stopped before replying".to_owned()))??;
        tracing::info!(
            threads = scheduled,
            "scheduled queued Agent Team child runs of unarchived threads"
        );
        Ok(report)
    }
}

#[async_trait]
impl crate::runtime::hooks::ObserverEventPublisher for RuntimeHandle {
    async fn publish_observer_event(&self, stream_id: &str, event: ServerEvent) {
        RuntimeHandle::publish_observer_event(self, stream_id, event).await;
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
        /// Agent Team child run that issued this command when it came from a scoped MCP call.
        caller_run_id: Option<String>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
        /// When the command entered the actor queue, for the wait-time histogram.
        queued_at: std::time::Instant,
    },
    /// A normalised provider event for one turn.
    Agent {
        turn_id: String,
        event: NormalizedAgentEvent,
    },
    /// A normalised provider event for one Agent Team worker.
    AgentTeamAgent {
        worker_id: String,
        event: NormalizedAgentEvent,
    },
    /// Notice from an Agent Team worker that its scheduler slot ended.
    AgentTeamSlotReleased {
        parent_thread_id: String,
        worker_id: String,
    },
    /// Record one progress event reported by an Agent Team worker.
    AgentTeamReportProgress {
        worker_id: String,
        summary: String,
        percent: Option<u32>,
        reply: oneshot::Sender<Result<(AgentTeamWorkerSummary, AgentTeamWorkerEvent), CoreError>>,
    },
    /// Record one escalation decision requested by an Agent Team worker.
    AgentTeamRequestDecision {
        worker_id: String,
        question: String,
        options: Vec<String>,
        recommended_option: Option<String>,
        impact: Option<String>,
        reply:
            oneshot::Sender<Result<(AgentTeamWorkerSummary, AgentTeamWorkerDecision), CoreError>>,
    },
    /// Reply to one Agent Team worker by handle, resolving decisions or resuming it.
    AgentTeamReplyWorker {
        thread_id: String,
        target: String,
        message: String,
        decision_id: Option<String>,
        caller_run_id: Option<String>,
        answered_by_leader: bool,
        reply: oneshot::Sender<Result<Value, CoreError>>,
    },
    /// Submit a Plan Artifact and bind it into the active orchestrator-delivery plan gate.
    AgentTeamSubmitPlan {
        request: SubmitOrchestratorPlanRequest,
        reply: oneshot::Sender<Result<Value, CoreError>>,
    },
    /// Complete global delivery verification after its provider-free command loop.
    AgentTeamDeliverVerifyReady {
        thread_id: String,
        playbook_run_id: String,
        all_passed: bool,
        results: Vec<braid_protocol::agent_team::AgentTeamVerificationResult>,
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
    /// Register one host-owned preview service as a background task of a thread.
    RegisterHostServiceTask {
        thread_id: String,
        title: String,
        service_url: String,
        reply: oneshot::Sender<Result<BackgroundTaskSummary, CoreError>>,
    },
    /// Converge one host-owned preview service task to a terminal status.
    FinishHostServiceTask {
        task_id: String,
        status: BackgroundTaskStatus,
        reply: oneshot::Sender<Result<Option<BackgroundTaskSummary>, CoreError>>,
    },
    /// Arm one one-shot completion wake hook for the next background task of a turn.
    RegisterBackgroundTaskNotifyHook {
        thread_id: String,
        turn_id: String,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Restart the newest interrupted turn of every eligible thread.
    ResumeInterruptedTurns {
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Fire host-directed notification wakes for armed tasks closed by startup reconciliation.
    NotifyClosedBackgroundTasks {
        tasks: Vec<BackgroundTaskSummary>,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Dispatch legacy idle threads whose persisted queue is unheld and non-empty.
    NormalizeQueuedThreads {
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Promote queued Agent Team child runs of every unarchived thread.
    ScheduleQueuedAgentTeamRuns {
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Notice from a worker that one supervised turn slot ended, so a waiting queue can drain.
    TurnSlotReleased { thread_id: String },
    /// Notice from the setup watcher that a workspace's setup terminal is no longer running.
    WorkspaceSetupSettled { workspace_id: String },
    /// Complete a workspace setup retry whose setup actions ran off the actor loop.
    WorkspaceSetupRetryReady {
        command_id: String,
        plan: workspaces::WorkspaceSetupRetryPlan,
        result: Result<threads::PreparedSetupActions, CoreError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Release every waiting setup gate left from a previous host process.
    RecoverSetupGates {
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Mark every active worktree whose checkout was removed outside Braid as cleaned.
    ReconcileRemovedWorkspaces {
        reply: oneshot::Sender<Result<usize, CoreError>>,
    },
    /// Commit the handoff activity card of a generated handoff after the worker settles.
    HandoffSettled {
        handoff: SettledHandoff,
        reply: oneshot::Sender<bool>,
    },
    /// Complete a provider session fork whose adapter call ran off the actor loop.
    ThreadForkReady {
        command_id: String,
        thread_id: String,
        now: i64,
        provider: String,
        result: Result<Option<String>, AdapterError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete one subagent child control whose adapter call ran off the actor loop.
    SubagentControlReady {
        command_id: String,
        thread_id: String,
        subagent_id: String,
        text: Option<String>,
        result: Result<(), CoreError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete one background task cancel whose adapter call ran off the actor loop.
    BackgroundTaskCancelReady {
        command_id: String,
        thread_id: String,
        task_id: String,
        result: Result<(), CoreError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Admit one pending provider background job after its 5 second threshold.
    PromoteBackgroundJob { job_id: String },
    /// Apply a model-generated readable branch name to one placeholder worktree.
    WorktreeRenameReady {
        thread_id: String,
        proposed_branch: String,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Complete a thread creation whose worktree setup ran off the serial actor loop.
    ThreadCreateReady {
        command_id: String,
        plan: threads::ThreadCreatePlan,
        result: Result<threads::ThreadCreateExecution, CoreError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a thread isolation whose worktree setup ran off the serial actor loop.
    ThreadIsolateReady {
        command_id: String,
        plan: threads::ThreadIsolatePlan,
        result: Result<threads::ThreadIsolateExecution, CoreError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a message submission whose automatic workspace reopen ran off the actor loop.
    MessageSubmitReady {
        command_id: String,
        params: MessageSubmitParams,
        now: i64,
        plan: workspaces::WorkspaceReopenPlan,
        result: Result<crate::ports::WorktreeReopenOutcome, PortError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Apply a first-message branch rename and run the dispatch held behind it.
    MessageSubmitBranchReady {
        command_id: String,
        thread_id: String,
        workspace: Workspace,
        renamed: Option<WorktreeRenameOutcome>,
        dispatch: Option<Box<Action>>,
    },
    /// Complete an explicit workspace reopen after its Git call.
    WorkspaceReopenReady {
        command_id: String,
        plan: workspaces::WorkspaceReopenPlan,
        result: Result<crate::ports::WorktreeReopenOutcome, PortError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a workspace merge after its Git call.
    WorkspaceMergeReady {
        command_id: String,
        plan: workspaces::WorkspaceMergePlan,
        result: Result<crate::ports::WorktreeMergeOutcome, PortError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete an Agent Team worktree merge after its checkpoint and Git merge calls.
    AgentTeamWorktreeMergeReady {
        command_id: String,
        plan: agent_team::AgentTeamWorktreeMergePlan,
        result: agent_team::AgentTeamWorktreeMergeExecution,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete an Agent Team worktree discard after its forced Git removal.
    AgentTeamWorktreeDiscardReady {
        command_id: String,
        plan: agent_team::AgentTeamWorktreeDiscardPlan,
        result: Result<(), PortError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a workspace clean after its terminal and Git checks.
    WorkspaceCleanReady {
        command_id: String,
        plan: workspaces::WorkspaceCleanPlan,
        result: Result<(), PortError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a workspace finish after its terminal and Git calls.
    WorkspaceFinishReady {
        command_id: String,
        plan: workspaces::WorkspaceFinishPlan,
        result: workspaces::WorkspaceFinishExecution,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete an explicit workspace commit after its Git call.
    WorkspaceCommitReady {
        command_id: String,
        plan: workspaces::WorkspaceCommitPlan,
        result: Result<crate::ports::WorkspaceCommitOutcome, PortError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete an explicit workspace push after its Git call.
    WorkspacePushReady {
        command_id: String,
        plan: workspaces::WorkspacePushPlan,
        result: Result<crate::ports::WorkspacePushOutcome, PortError>,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a checkpoint restore after Git and provider work.
    CheckpointRestoreReady {
        command_id: String,
        plan: workspaces::CheckpointRestorePlan,
        result: workspaces::CheckpointRestoreExecution,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a checkpoint undo after Git and provider work.
    CheckpointUndoReady {
        command_id: String,
        plan: workspaces::CheckpointUndoPlan,
        result: workspaces::CheckpointUndoExecution,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete a Quick Action run after config, trust and terminal work.
    QuickActionRunReady {
        command_id: String,
        plan: quick_actions::QuickActionRunPlan,
        result: quick_actions::QuickActionRunExecution,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    },
    /// Complete an action approval response after trust and terminal work.
    ActionApprovalRespondReady {
        command_id: String,
        plan: approvals::ActionApprovalRespondPlan,
        result: approvals::ActionApprovalRespondExecution,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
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

    async fn settle_handoff(&self, handoff: SettledHandoff) -> bool {
        let (reply, response) = oneshot::channel();
        if self
            .tx
            .send(RuntimeRequest::HandoffSettled { handoff, reply })
            .await
            .is_err()
        {
            return false;
        }
        response.await.unwrap_or(false)
    }

    async fn turn_slot_released(&self, thread_id: String) {
        // Worker cleanup must never wait on a busy or stopping actor; a full channel retries off
        // the worker task and a closed one simply drops the notice.
        match self
            .tx
            .try_send(RuntimeRequest::TurnSlotReleased { thread_id })
        {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(request)) => {
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(request).await;
                });
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }

    async fn agent_team_agent_event(&self, worker_id: String, event: NormalizedAgentEvent) {
        let _ = self
            .tx
            .send(RuntimeRequest::AgentTeamAgent { worker_id, event })
            .await;
    }

    async fn agent_team_slot_released(&self, parent_thread_id: String, worker_id: String) {
        match self.tx.try_send(RuntimeRequest::AgentTeamSlotReleased {
            parent_thread_id,
            worker_id,
        }) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(request)) => {
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(request).await;
                });
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
}

/// An asynchronous follow-up that runs only after the command transaction commits.
enum Action {
    Dispatch {
        thread: Box<Thread>,
        turn: Box<Turn>,
        cwd: PathBuf,
        /// Portable handoff plan generated by the worker before its provider starts.
        handoff: Option<HandoffPlan>,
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
    /// Discard a pending provider wake that the committed command cancelled or ignored.
    CancelWake {
        provider: String,
        wake_key: String,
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
    /// Poll a workspace's setup terminal off the actor and report when it exits.
    PollSetupCompletion {
        workspace_id: String,
    },
    /// Drain the idle queue of a thread after its setup gate released.
    DrainThread {
        thread_id: String,
    },
    /// Forward a committed steering message to one Agent Team child run.
    AgentTeamSteer {
        worker_id: String,
        text: String,
    },
    /// Cancel one committed Agent Team child run in the supervisor.
    AgentTeamCancel {
        worker_id: String,
    },
    /// Deliver one committed approval decision to an Agent Team child run.
    AgentTeamRespondApproval {
        worker_id: String,
        request_id: String,
        decision: ApprovalDecision,
    },
    /// Release pending mirror entries and waiters of cancelled agent-team approvals.
    ReleaseAgentTeamApprovals {
        thread_id: String,
        approvals: Vec<Approval>,
    },
    /// Dispatch one committed Agent Team child run that entered `preparing`.
    AgentTeamDispatch {
        worker_id: String,
    },
    /// Promote the oldest queued Agent Team child run when a slot is free.
    DrainAgentTeamQueue {
        thread_id: String,
    },
    /// Continue the main session for an armed background task that reached a terminal state.
    NotifyBackgroundTask {
        task: Box<BackgroundTaskSummary>,
        force: bool,
    },
    /// Dispatch a DirectedWake turn already persisted by a playbook stage wake.
    AgentTeamDispatchWake {
        thread: Box<Thread>,
        turn: Box<Turn>,
        cwd: PathBuf,
    },
    /// Start one automatic merge for an orchestrator-delivery stage worker.
    AgentTeamPlaybookMerge {
        thread_id: String,
        worker_id: String,
    },
    /// Run global verification over the parent workspace after all delivery merges.
    AgentTeamDeliverVerify {
        thread_id: String,
        playbook_run_id: String,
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
pub(super) struct Outcome {
    thread_id: String,
    events: Vec<(&'static str, ServerEvent)>,
    /// Workspace-scoped frames to publish once the transaction commits.
    notices: Vec<WorkspaceNotice>,
    /// Host-scoped frames to publish once the transaction commits.
    host_events: Vec<ServerEvent>,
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
            host_events: Vec::new(),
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
            host_events: Vec::new(),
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

/// Result of a command preflight transaction that either commits now or starts external work.
pub(super) enum Preflight<T> {
    Complete(Box<Outcome>),
    External(T),
}

impl<T> Preflight<T> {
    /// Complete a preflight without external work.
    pub(super) fn complete(outcome: Outcome) -> Self {
        Self::Complete(Box::new(outcome))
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

/// In-memory projection of one active turn used by the zero-SQL streaming delta path.
#[derive(Clone, Debug)]
struct ActiveTurnMeta {
    thread_id: String,
    ordinal: i64,
    status: TurnStatus,
    generation: u64,
    provider: String,
}

/// One provider-reported background job held in memory until it reaches admission.
#[derive(Clone, Debug)]
struct PendingBackgroundJob {
    job_id: String,
    thread_id: String,
    turn_id: String,
    turn_ordinal: Option<i64>,
    provider: String,
    title: String,
    badge: Option<String>,
    command: Option<String>,
    cwd: Option<String>,
    output_preview: Option<String>,
    output_truncated: bool,
    started_at: i64,
    updated_at: i64,
    /// Whether the hook consumed when this candidate was created armed it for completion wake.
    notify_on_completion: bool,
    /// Abort handle of the one admission timer armed for this candidate.
    timer: tokio::task::AbortHandle,
}

/// One provider wake waiting for the thread's active turn to finish before it attaches.
#[derive(Clone, Debug)]
struct PendingProviderWake {
    source_turn: Turn,
    wake_key: String,
    provider_session_id: String,
}

/// One hidden continuation turn created when a pending provider wake dispatches.
struct DispatchedWake {
    turn: Turn,
    thread: Thread,
    cwd: PathBuf,
}

/// Host-internal hook subscriptions and their one-shot trigger state.
///
/// External `hooks.toml` commands stay in [`HookRegistry`] and enqueue through the hook outbox.
/// The host's own hooks live here instead: one-shot `background_task_notify` registrations and the
/// built-in subscribers of committed events share this registry and dispatch entry, and none of
/// them is exposed as a user hook.
#[derive(Default)]
struct InternalHookRegistry {
    /// Unbound completion wake hooks, keyed by `(thread_id, turn_id)`, counting queued hooks.
    background_notify: std::sync::Mutex<HashMap<(String, String), usize>>,
}

impl InternalHookRegistry {
    /// Queue one one-shot completion wake hook for the next background task of a turn.
    fn register_background_notify(&self, thread_id: &str, turn_id: &str) {
        *self
            .background_notify
            .lock_or_recover()
            .entry((thread_id.to_owned(), turn_id.to_owned()))
            .or_default() += 1;
    }

    /// Consume one queued hook of a turn, reporting whether a task may arm completion wake.
    fn consume_background_notify(&self, thread_id: &str, turn_id: &str) -> bool {
        let key = (thread_id.to_owned(), turn_id.to_owned());
        let mut hooks = self.background_notify.lock_or_recover();
        let Some(count) = hooks.get_mut(&key) else {
            return false;
        };
        if *count > 1 {
            *count -= 1;
        } else {
            hooks.remove(&key);
        }
        true
    }

    /// Consume one queued hook into the wake policy a newly persisted task must record.
    fn consume_background_notify_policy(
        &self,
        thread_id: &str,
        turn_id: &str,
    ) -> Option<BackgroundTaskWakePolicy> {
        self.consume_background_notify(thread_id, turn_id)
            .then_some(BackgroundTaskWakePolicy::OnCompletion)
    }

    /// Drop every unbound hook of a turn that reached a terminal state.
    fn expire_turn(&self, turn_id: &str) {
        self.background_notify
            .lock_or_recover()
            .retain(|(_, owner), _| owner != turn_id);
    }

    /// Drop every unbound hook of an archived or deleted thread.
    fn expire_thread(&self, thread_id: &str) {
        self.background_notify
            .lock_or_recover()
            .retain(|(owner, _), _| owner != thread_id);
    }

    /// Drop every unbound hook on host shutdown or project deletion.
    fn clear_background_notify(&self) {
        self.background_notify.lock_or_recover().clear();
    }
}

/// One built-in, in-process subscriber of committed events.
///
/// Subscribers run inside the event's command transaction beside external-hook enqueueing and are
/// selected from one table by the signal they observe. They are host effects, never `hooks.toml`
/// entries, and never gate or veto an event.
#[derive(Clone, Copy)]
struct BuiltinSubscriber {
    effect: BuiltinEffect,
}

/// A host effect scheduled by one built-in subscriber.
#[derive(Clone, Copy)]
enum BuiltinEffect {
    /// Title, branch name, checkpoint and pull-request refresh of a completed turn.
    TurnCompletedEffects,
    /// One host-directed completion wake for an armed terminal background task.
    BackgroundTaskFinishedWake,
}

impl BuiltinEffect {
    /// Whether this built-in effect observes the committed event and its derived hook events.
    fn observes(self, event: &ServerEvent, derived: &[HookEvent]) -> bool {
        match self {
            Self::TurnCompletedEffects => matches!(event, ServerEvent::TurnCompleted { .. }),
            Self::BackgroundTaskFinishedWake => derived
                .iter()
                .any(|hook| hook.event == HookEventKind::BackgroundTaskFinished),
        }
    }
}

/// The built-in subscribers every committed server event is dispatched to.
const BUILTIN_SUBSCRIBERS: &[BuiltinSubscriber] = &[
    BuiltinSubscriber {
        effect: BuiltinEffect::TurnCompletedEffects,
    },
    BuiltinSubscriber {
        effect: BuiltinEffect::BackgroundTaskFinishedWake,
    },
];

/// The one loop that applies commands and provider events in arrival order.
struct Actor {
    storage: Storage,
    requests: mpsc::Sender<RuntimeRequest>,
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
    /// Stable host identity addressed by host-scoped events.
    host_id: Option<String>,
    /// Bounds how many startup-resumed dispatches reach their provider at once.
    resume_semaphore: Arc<tokio::sync::Semaphore>,
    /// Largest number of interrupted turns one startup pass resumes.
    resume_budget: usize,
    /// Background dispatches of startup-resumed turns, drained before shutdown replies.
    resume_tasks: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// Last persisted stream update of each background task, keyed by task id.
    background_task_updates: std::sync::Mutex<HashMap<String, i64>>,
    /// Background tasks whose lifecycle is owned by provider job updates, keyed by task id to
    /// the turn that owns the task.
    provider_managed_tasks: std::sync::Mutex<HashMap<String, String>>,
    /// Provider jobs waiting out the admission threshold, keyed by job id.
    pending_background_jobs: std::sync::Mutex<HashMap<String, PendingBackgroundJob>>,
    /// Host-internal hook subscriptions: one-shot completion wakes and built-in subscribers.
    internal_hooks: InternalHookRegistry,
    /// Provider wakes waiting for their thread's active turn, keyed by thread id in arrival order.
    pending_provider_wakes: std::sync::Mutex<HashMap<String, Vec<PendingProviderWake>>>,
    /// Last persisted streamed output of each tool call, keyed by thread and tool call id.
    tool_progress_updates: std::sync::Mutex<HashMap<(String, String), i64>>,
    /// Live turns consulted by streaming agent events without a SQLite read.
    active_turns: std::sync::Mutex<HashMap<String, ActiveTurnMeta>>,
    /// In-memory structured worker turn buffers keyed by worker id.
    worker_turn_states:
        std::sync::Mutex<HashMap<String, agent_team_worker_turns::ActiveWorkerTurn>>,
    /// In-flight external operations keyed by command and resource reservation.
    operation_reservations: std::sync::Mutex<HashMap<String, String>>,
}

impl Actor {
    fn insert_pending_provider_wake(&self, wake: PendingProviderWake) {
        let thread_id = wake.source_turn.thread_id.clone();
        self.pending_provider_wakes
            .lock_or_recover()
            .entry(thread_id)
            .or_default()
            .push(wake);
    }

    fn has_pending_provider_wake_key(&self, wake_key: &str) -> bool {
        self.pending_provider_wakes
            .lock_or_recover()
            .values()
            .flatten()
            .any(|wake| wake.wake_key == wake_key)
    }

    fn has_pending_provider_wake_for_thread(&self, thread_id: &str) -> bool {
        self.pending_provider_wakes
            .lock_or_recover()
            .get(thread_id)
            .is_some_and(|wakes| !wakes.is_empty())
    }

    fn take_pending_provider_wake(&self, thread_id: &str) -> Option<PendingProviderWake> {
        let mut pending = self.pending_provider_wakes.lock_or_recover();
        let wake = pending.get_mut(thread_id)?.remove(0);
        if pending.get(thread_id).is_some_and(Vec::is_empty) {
            pending.remove(thread_id);
        }
        Some(wake)
    }

    fn requeue_pending_provider_wake_front(&self, wake: PendingProviderWake) {
        let thread_id = wake.source_turn.thread_id.clone();
        self.pending_provider_wakes
            .lock_or_recover()
            .entry(thread_id)
            .or_default()
            .insert(0, wake);
    }

    fn take_pending_provider_wakes_for_thread(&self, thread_id: &str) -> Vec<PendingProviderWake> {
        self.pending_provider_wakes
            .lock_or_recover()
            .remove(thread_id)
            .unwrap_or_default()
    }

    fn take_all_pending_provider_wakes(&self) -> Vec<PendingProviderWake> {
        self.pending_provider_wakes
            .lock_or_recover()
            .drain()
            .flat_map(|(_, wakes)| wakes)
            .collect()
    }

    /// Validate the oldest pending provider wake and open its hidden continuation turn.
    ///
    /// Invalid wakes are cancelled back to their provider, deferred wakes stay queued in memory, and
    /// a dispatched wake creates a preparing turn with no synthetic user message and no queue row.
    async fn dispatch_pending_provider_wake(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        thread_id: &str,
        now: i64,
        actions: &mut Vec<Action>,
    ) -> Result<Option<DispatchedWake>, CoreError> {
        loop {
            let Some(wake) = self.take_pending_provider_wake(thread_id) else {
                return Ok(None);
            };
            match plan_pending_wake_dispatch(transaction, &wake, now).await? {
                PendingWakeDispatch::Dispatched(dispatched) => return Ok(Some(*dispatched)),
                PendingWakeDispatch::Cancelled { provider, wake_key } => {
                    actions.push(Action::CancelWake { provider, wake_key })
                }
                PendingWakeDispatch::Deferred => {
                    self.requeue_pending_provider_wake_front(wake);
                    return Ok(None);
                }
            }
        }
    }

    fn cancel_provider_wakes(&self, wakes: Vec<PendingProviderWake>) {
        for wake in wakes {
            let providers = self.providers.clone();
            let provider = wake.source_turn.provider;
            let wake_key = wake.wake_key;
            tokio::spawn(async move {
                if let Some(adapter) = providers.get(&provider)
                    && let Err(error) = adapter.cancel_wake(&wake_key).await
                {
                    tracing::debug!(
                        %provider,
                        %wake_key,
                        %error,
                        "cancelling a pending provider wake failed"
                    );
                }
            });
        }
    }

    async fn run(self, mut requests: mpsc::Receiver<RuntimeRequest>) {
        while let Some(request) = requests.recv().await {
            // Every awaited handler is boxed so the actor loop's debug poll frame stays inside the
            // default thread stack budget while all commands remain on one serial path.
            match request {
                RuntimeRequest::Command {
                    envelope,
                    caller_run_id,
                    reply,
                    queued_at,
                } => {
                    crate::metrics::global().record_actor_command_dequeued();
                    let waited_ms =
                        u64::try_from(queued_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                    crate::metrics::global().record_actor_command_wait_ms(waited_ms);
                    let command_id = envelope.command_id;
                    match envelope.command {
                        Command::ThreadFork { thread_id } => {
                            Box::pin(self.handle_thread_fork_command(command_id, thread_id, reply))
                                .await;
                        }
                        Command::SubagentSteer {
                            thread_id,
                            subagent_id,
                            text,
                        } => {
                            Box::pin(self.handle_subagent_control_command(
                                command_id,
                                thread_id,
                                subagent_id,
                                Some(text),
                                reply,
                            ))
                            .await;
                        }
                        Command::SubagentCancel {
                            thread_id,
                            subagent_id,
                        } => {
                            Box::pin(self.handle_subagent_control_command(
                                command_id,
                                thread_id,
                                subagent_id,
                                None,
                                reply,
                            ))
                            .await;
                        }
                        Command::BackgroundTaskCancel { thread_id, task_id } => {
                            Box::pin(self.handle_background_task_cancel_command(
                                command_id, thread_id, task_id, reply,
                            ))
                            .await;
                        }
                        Command::ThreadCreate(params) => {
                            Box::pin(self.handle_thread_create_command(command_id, params, reply))
                                .await;
                        }
                        Command::ThreadIsolate { thread_id } => {
                            Box::pin(
                                self.handle_thread_isolate_command(command_id, thread_id, reply),
                            )
                            .await;
                        }
                        Command::MessageSubmit(params) => {
                            Box::pin(self.handle_message_submit_command(command_id, params, reply))
                                .await;
                        }
                        Command::AgentTeamWorktreeMerge(params) => {
                            Box::pin(self.handle_agent_team_worktree_merge_command(
                                command_id,
                                params,
                                caller_run_id,
                                false,
                                reply,
                            ))
                            .await;
                        }
                        Command::AgentTeamWorktreeDiscard(params) => {
                            Box::pin(self.handle_agent_team_worktree_discard_command(
                                command_id,
                                params,
                                caller_run_id,
                                reply,
                            ))
                            .await;
                        }
                        Command::WorkspaceReopen {
                            project_id,
                            workspace_id,
                        } => {
                            Box::pin(self.handle_workspace_reopen_command(
                                command_id,
                                project_id,
                                workspace_id,
                                reply,
                            ))
                            .await;
                        }
                        Command::WorkspaceSetupRetry {
                            project_id,
                            workspace_id,
                        } => {
                            Box::pin(self.handle_workspace_setup_retry_command(
                                command_id,
                                project_id,
                                workspace_id,
                                reply,
                            ))
                            .await;
                        }
                        Command::WorkspaceMerge {
                            project_id,
                            workspace_id,
                            merge_target_branch,
                        } => {
                            Box::pin(self.handle_workspace_merge_command(
                                command_id,
                                project_id,
                                workspace_id,
                                merge_target_branch,
                                reply,
                            ))
                            .await;
                        }
                        Command::WorkspaceClean {
                            project_id,
                            workspace_id,
                            force,
                        } => {
                            Box::pin(self.handle_workspace_clean_command(
                                command_id,
                                project_id,
                                workspace_id,
                                force,
                                reply,
                            ))
                            .await;
                        }
                        Command::WorkspaceFinish {
                            project_id,
                            workspace_id,
                        } => {
                            Box::pin(self.handle_workspace_finish_command(
                                command_id,
                                project_id,
                                workspace_id,
                                reply,
                            ))
                            .await;
                        }
                        Command::WorkspaceCommit {
                            project_id,
                            workspace_id,
                            message,
                        } => {
                            Box::pin(self.handle_workspace_commit_command(
                                command_id,
                                project_id,
                                workspace_id,
                                message,
                                reply,
                            ))
                            .await;
                        }
                        Command::WorkspacePush {
                            project_id,
                            workspace_id,
                        } => {
                            Box::pin(self.handle_workspace_push_command(
                                command_id,
                                project_id,
                                workspace_id,
                                reply,
                            ))
                            .await;
                        }
                        Command::CheckpointRestore {
                            thread_id,
                            target_turn_id,
                            restore_mode,
                            checkpoint_id,
                            confirm_skipped_files,
                        } => {
                            Box::pin(self.handle_checkpoint_restore_command(
                                command_id,
                                thread_id,
                                target_turn_id,
                                restore_mode,
                                checkpoint_id,
                                confirm_skipped_files,
                                reply,
                            ))
                            .await;
                        }
                        Command::CheckpointUndoRestore { thread_id } => {
                            Box::pin(
                                self.handle_checkpoint_undo_command(command_id, thread_id, reply),
                            )
                            .await;
                        }
                        Command::QuickActionRun {
                            project_id,
                            workspace_id,
                            thread_id,
                            action_id,
                        } => {
                            Box::pin(self.handle_quick_action_run_command(
                                command_id,
                                project_id,
                                workspace_id,
                                thread_id,
                                action_id,
                                reply,
                            ))
                            .await;
                        }
                        Command::ActionApprovalRespond {
                            approval_id,
                            outcome,
                        } => {
                            Box::pin(self.handle_action_approval_respond_command(
                                command_id,
                                approval_id,
                                outcome,
                                reply,
                            ))
                            .await;
                        }
                        command => {
                            let result = Box::pin(self.handle_command(
                                CommandEnvelope {
                                    command_id,
                                    command,
                                },
                                caller_run_id,
                            ))
                            .await;
                            let _ = reply.send(result);
                        }
                    }
                }
                RuntimeRequest::Agent { turn_id, event } => {
                    if let Err(error) = Box::pin(self.handle_agent(turn_id, event)).await {
                        tracing::warn!(%error, "agent event was not applied");
                    }
                }
                RuntimeRequest::AgentTeamAgent { worker_id, event } => {
                    if let Err(error) =
                        Box::pin(self.handle_agent_team_agent(worker_id, event)).await
                    {
                        tracing::warn!(%error, "agent_team worker event was not applied");
                    }
                }
                RuntimeRequest::AgentTeamSlotReleased {
                    parent_thread_id,
                    worker_id,
                } => {
                    if let Err(error) = Box::pin(
                        self.handle_agent_team_slot_released(&parent_thread_id, &worker_id),
                    )
                    .await
                    {
                        tracing::warn!(
                            %parent_thread_id,
                            %worker_id,
                            %error,
                            "releasing an Agent Team slot failed"
                        );
                    }
                }
                RuntimeRequest::AgentTeamReportProgress {
                    worker_id,
                    summary,
                    percent,
                    reply,
                } => {
                    let result =
                        Box::pin(self.handle_report_agent_team_worker_progress(
                            &worker_id, &summary, percent,
                        ))
                        .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::AgentTeamRequestDecision {
                    worker_id,
                    question,
                    options,
                    recommended_option,
                    impact,
                    reply,
                } => {
                    let result = Box::pin(self.handle_request_agent_team_worker_decision(
                        &worker_id,
                        &question,
                        options,
                        recommended_option,
                        impact,
                    ))
                    .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::AgentTeamReplyWorker {
                    thread_id,
                    target,
                    message,
                    decision_id,
                    caller_run_id,
                    answered_by_leader,
                    reply,
                } => {
                    let result = Box::pin(self.handle_agent_team_reply_worker(
                        thread_id,
                        target,
                        message,
                        decision_id,
                        caller_run_id,
                        answered_by_leader,
                    ))
                    .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::AgentTeamSubmitPlan { request, reply } => {
                    let result = Box::pin(self.handle_agent_team_submit_plan(request)).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::AgentTeamDeliverVerifyReady {
                    thread_id,
                    playbook_run_id,
                    all_passed,
                    results,
                } => {
                    if let Err(error) = Box::pin(self.handle_agent_team_deliver_verify_ready(
                        &thread_id,
                        &playbook_run_id,
                        all_passed,
                        &results,
                    ))
                    .await
                    {
                        tracing::warn!(
                            %thread_id,
                            %playbook_run_id,
                            %error,
                            "applying Agent Team deliver verification failed"
                        );
                    }
                }
                RuntimeRequest::HandoffSettled { handoff, reply } => {
                    let accepted = match Box::pin(self.persist_settled_handoff(handoff)).await {
                        Ok(accepted) => accepted,
                        Err(error) => {
                            tracing::warn!(%error, "persisting a settled handoff activity failed");
                            false
                        }
                    };
                    let _ = reply.send(accepted);
                }
                RuntimeRequest::ThreadForkReady {
                    command_id,
                    thread_id,
                    now,
                    provider,
                    result,
                    reply,
                } => {
                    let response = Box::pin(
                        self.finish_thread_fork(command_id, thread_id, now, provider, result),
                    )
                    .await;
                    let _ = reply.send(response);
                }
                RuntimeRequest::SubagentControlReady {
                    command_id,
                    thread_id,
                    subagent_id,
                    text,
                    result,
                    reply,
                } => {
                    let response = Box::pin(self.finish_subagent_control(
                        command_id,
                        thread_id,
                        subagent_id,
                        text,
                        result,
                    ))
                    .await;
                    let _ = reply.send(response);
                }
                RuntimeRequest::BackgroundTaskCancelReady {
                    command_id,
                    thread_id,
                    task_id,
                    result,
                    reply,
                } => {
                    let response = Box::pin(
                        self.finish_background_task_cancel(command_id, thread_id, task_id, result),
                    )
                    .await;
                    let _ = reply.send(response);
                }
                RuntimeRequest::PromoteBackgroundJob { job_id } => {
                    if let Err(error) = Box::pin(self.promote_background_job(job_id)).await {
                        tracing::warn!(%error, "promoting a provider background job failed");
                    }
                }
                RuntimeRequest::WorktreeRenameReady {
                    thread_id,
                    proposed_branch,
                    reply,
                } => {
                    let result = Box::pin(
                        self.apply_generated_worktree_branch(&thread_id, &proposed_branch),
                    )
                    .await;
                    if let Err(error) = &result {
                        tracing::warn!(
                            %thread_id,
                            %error,
                            "applying a generated worktree branch name failed"
                        );
                    }
                    let _ = reply.send(result);
                }
                RuntimeRequest::ThreadCreateReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_thread_create(command_id.clone(), plan, result)).await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::ThreadIsolateReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_thread_isolate(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::MessageSubmitReady {
                    command_id,
                    params,
                    now,
                    plan,
                    result,
                    reply,
                } => {
                    let response = Box::pin(self.finish_message_submit_ready(
                        command_id.clone(),
                        params,
                        now,
                        plan,
                        result,
                    ))
                    .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::MessageSubmitBranchReady {
                    command_id,
                    thread_id,
                    workspace,
                    renamed,
                    dispatch,
                } => {
                    Box::pin(self.finish_message_submit_branch(
                        command_id, thread_id, workspace, renamed, dispatch,
                    ))
                    .await;
                }
                RuntimeRequest::WorkspaceReopenReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_workspace_reopen(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::WorkspaceMergeReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_workspace_merge(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::AgentTeamWorktreeMergeReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response = Box::pin(self.finish_agent_team_worktree_merge(
                        command_id.clone(),
                        plan,
                        result,
                    ))
                    .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::AgentTeamWorktreeDiscardReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response = Box::pin(self.finish_agent_team_worktree_discard(
                        command_id.clone(),
                        plan,
                        result,
                    ))
                    .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::WorkspaceCleanReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_workspace_clean(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::WorkspaceFinishReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_workspace_finish(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::WorkspaceCommitReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_workspace_commit(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::WorkspacePushReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_workspace_push(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::CheckpointRestoreReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_checkpoint_restore(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::CheckpointUndoReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_checkpoint_undo(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::QuickActionRunReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response =
                        Box::pin(self.finish_quick_action_run(command_id.clone(), plan, result))
                            .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::ActionApprovalRespondReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response = Box::pin(self.finish_action_approval_respond(
                        command_id.clone(),
                        plan,
                        result,
                    ))
                    .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::RenameThread {
                    thread_id,
                    title,
                    auto,
                    expected_title,
                    reply,
                } => {
                    let result =
                        Box::pin(self.rename_thread(thread_id, title, auto, expected_title)).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::PersistCheckpoint {
                    thread_id,
                    turn_id,
                    checkpoint_id,
                    snapshot,
                    reply,
                } => {
                    let result = Box::pin(self.persist_checkpoint(
                        thread_id,
                        turn_id,
                        checkpoint_id,
                        snapshot,
                    ))
                    .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::PersistPullRequests {
                    thread_id,
                    pull_requests,
                    reply,
                } => {
                    let result =
                        Box::pin(self.persist_pull_requests(thread_id, pull_requests)).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::RegisterHostServiceTask {
                    thread_id,
                    title,
                    service_url,
                    reply,
                } => {
                    let result =
                        Box::pin(self.register_host_service_task(thread_id, title, service_url))
                            .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::RegisterBackgroundTaskNotifyHook {
                    thread_id,
                    turn_id,
                    reply,
                } => {
                    let result =
                        Box::pin(self.register_background_task_notify_hook(&thread_id, &turn_id))
                            .await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::FinishHostServiceTask {
                    task_id,
                    status,
                    reply,
                } => {
                    let result = Box::pin(self.finish_host_service_task(task_id, status)).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::ResumeInterruptedTurns { reply } => {
                    let result = Box::pin(self.resume_interrupted_turns()).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::NotifyClosedBackgroundTasks { tasks, reply } => {
                    let now = crate::now_ms();
                    let mut first_error = None;
                    for task in &tasks {
                        if let Err(error) = self
                            .enqueue_background_task_notify_wake(task, now, true)
                            .await
                        {
                            tracing::warn!(
                                task_id = %task.task_id,
                                %error,
                                "enqueueing a startup background task notification wake failed"
                            );
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                    let _ = reply.send(match first_error {
                        Some(error) => Err(error),
                        None => Ok(()),
                    });
                }
                RuntimeRequest::NormalizeQueuedThreads { reply } => {
                    let result = Box::pin(self.normalize_idle_queued_threads()).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::ScheduleQueuedAgentTeamRuns { reply } => {
                    let result = Box::pin(self.schedule_queued_agent_team_workers()).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::TurnSlotReleased { thread_id } => {
                    if let Err(error) = Box::pin(self.drain_idle_thread_queue(&thread_id)).await {
                        tracing::warn!(
                            %thread_id,
                            %error,
                            "draining a queued turn after slot release failed"
                        );
                    }
                }
                RuntimeRequest::WorkspaceSetupSettled { workspace_id } => {
                    if let Err(error) =
                        Box::pin(self.settle_workspace_setup_gate(&workspace_id)).await
                    {
                        tracing::warn!(
                            %workspace_id,
                            %error,
                            "settling a workspace setup gate failed"
                        );
                    }
                }
                RuntimeRequest::WorkspaceSetupRetryReady {
                    command_id,
                    plan,
                    result,
                    reply,
                } => {
                    let response = Box::pin(self.finish_workspace_setup_retry(
                        command_id.clone(),
                        plan,
                        result,
                    ))
                    .await;
                    self.release_operation(&command_id);
                    let _ = reply.send(response);
                }
                RuntimeRequest::RecoverSetupGates { reply } => {
                    let result = Box::pin(self.recover_workspace_setup_gates()).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::ReconcileRemovedWorkspaces { reply } => {
                    let result = Box::pin(self.reconcile_removed_workspaces()).await;
                    let _ = reply.send(result);
                }
                RuntimeRequest::Shutdown { reply } => {
                    // A spawned resume dispatch may still be inside `adapter.start_turn`. Draining
                    // its task before replying means the supervisor has recorded the run (or the
                    // task already returned) before `RuntimeHandle::shutdown` cancels supervised
                    // turns, so a resumed provider process can never register after the drain.
                    let tasks = std::mem::take(&mut *self.resume_tasks.lock_or_recover());
                    for task in tasks {
                        let _ = task.await;
                    }
                    self.clear_all_pending_background_jobs();
                    self.internal_hooks.clear_background_notify();
                    let wakes = self.take_all_pending_provider_wakes();
                    self.cancel_provider_wakes(wakes);
                    if let Err(error) = self.persist_active_turn_outputs().await {
                        tracing::warn!(
                            %error,
                            "saving active turn outputs before shutdown failed"
                        );
                    }
                    let _ = reply.send(());
                    break;
                }
            }
        }
    }

    /// Replay an existing command receipt or reject a command that is still being applied.
    async fn enter_command(
        &self,
        command_id: &str,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) -> Option<oneshot::Sender<Result<CommandResponse, CoreError>>> {
        match self.receipt_response(command_id).await {
            Ok(Some(response)) => {
                let _ = reply.send(Ok(response));
                return None;
            }
            Ok(None) => {}
            Err(error) => {
                let _ = reply.send(Err(error));
                return None;
            }
        }
        if self.command_in_flight(command_id) {
            let _ = reply.send(Ok(CommandResponse {
                command_id: command_id.to_owned(),
                status: CommandStatus::Rejected,
                data: Value::Null,
                error: Some(ErrorBody {
                    code: ErrorCode::InvalidState,
                    message: "the command is still being applied".to_owned(),
                    detail: None,
                }),
            }));
            return None;
        }
        Some(reply)
    }

    /// Open the command's write transaction, reporting a storage error to the reply channel.
    async fn begin_command_write(
        &self,
        reply: oneshot::Sender<Result<CommandResponse, CoreError>>,
    ) -> Option<(
        Transaction<'_, Sqlite>,
        oneshot::Sender<Result<CommandResponse, CoreError>>,
    )> {
        match self.storage.begin_write().await {
            Ok(transaction) => Some((transaction, reply)),
            Err(error) => {
                let _ = reply.send(Err(error));
                None
            }
        }
    }

    /// Whether a receipt already answers this command id.
    async fn receipt_response(
        &self,
        command_id: &str,
    ) -> Result<Option<CommandResponse>, CoreError> {
        Ok(self
            .storage
            .command_receipt(command_id)
            .await?
            .map(|data| CommandResponse {
                command_id: command_id.to_owned(),
                status: CommandStatus::AlreadyAccepted,
                data,
                error: None,
            }))
    }

    /// Reserve a command id and its external-operation resources.
    ///
    /// The serial actor keeps acting as the only state writer, while one slow Git or terminal
    /// operation runs on a detached task. A second command that targets a reserved resource gets
    /// a deterministic rejected receipt instead of racing stale preconditions.
    fn reserve_operation(&self, command_id: &str, keys: &[String]) -> bool {
        let mut reservations = self.operation_reservations.lock_or_recover();
        let command_key = format!("command:{command_id}");
        if reservations.contains_key(&command_key)
            || keys.iter().any(|key| reservations.contains_key(key))
        {
            return false;
        }
        reservations.insert(command_key, command_id.to_owned());
        for key in keys {
            reservations.insert(key.clone(), command_id.to_owned());
        }
        true
    }

    /// Release every reservation held by one completed command.
    fn release_operation(&self, command_id: &str) {
        self.operation_reservations
            .lock_or_recover()
            .retain(|_, owner| owner != command_id);
    }

    fn command_in_flight(&self, command_id: &str) -> bool {
        self.operation_reservations
            .lock_or_recover()
            .contains_key(&format!("command:{command_id}"))
    }

    fn reservation_held(&self, key: &str) -> bool {
        self.operation_reservations
            .lock_or_recover()
            .contains_key(key)
    }

    fn project_operation_key(project_id: &str) -> String {
        format!("project:{project_id}")
    }

    fn agent_team_merge_operation_key(run_id: &str) -> String {
        format!("agent_team_merge:{run_id}")
    }

    fn approval_operation_key(approval_id: &str) -> String {
        format!("approval:{approval_id}")
    }

    fn thread_operation_key(thread_id: &str) -> String {
        format!("thread:{thread_id}")
    }

    /// Commit one planned outcome, publish its effects and return its wire response.
    async fn commit_command_outcome(
        &self,
        command_id: &str,
        transaction: Transaction<'_, Sqlite>,
        mut outcome: Outcome,
        now: i64,
    ) -> Result<CommandResponse, CoreError> {
        let receipt = serde_json::to_string(&outcome.data)?;
        self.finalize(
            transaction,
            &outcome.thread_id,
            &outcome.events,
            Some((command_id, &receipt)),
            now,
        )
        .await?;
        if let Some(cleanup) = outcome.terminal_cleanup.take() {
            self.release_terminal_state(cleanup);
        }
        let notices = std::mem::take(&mut outcome.notices);
        self.publish_notices(notices).await;
        let host_events = std::mem::take(&mut outcome.host_events);
        self.publish_host_events(host_events);
        let actions = std::mem::take(&mut outcome.actions);
        self.execute(actions).await;
        Ok(CommandResponse {
            command_id: command_id.to_owned(),
            status: outcome.status,
            data: outcome.data,
            error: outcome.error,
        })
    }

    /// Commit a rejection that needs no database mutation besides its receipt.
    async fn reject_command(
        &self,
        command_id: &str,
        thread_id: &str,
        code: ErrorCode,
        message: String,
        now: i64,
    ) -> Result<CommandResponse, CoreError> {
        let outcome = Outcome::rejected_with(thread_id, code, message);
        let transaction = self.storage.begin_write().await?;
        self.commit_command_outcome(command_id, transaction, outcome, now)
            .await
    }

    async fn handle_command(
        &self,
        envelope: CommandEnvelope,
        caller_run_id: Option<String>,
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
        if let Command::AgentTeamAgentList(params) = &envelope.command {
            return self
                .handle_agent_team_agent_list(command_id, params.clone())
                .await;
        }
        if let Command::AgentTeamAgentPreviewPrompt(params) = &envelope.command {
            return self
                .handle_agent_team_agent_preview_prompt(command_id, params.clone())
                .await;
        }
        if let Command::AgentTeamWorkerHistory(params) = &envelope.command {
            return self
                .handle_agent_team_worker_history(
                    command_id,
                    params.clone(),
                    caller_run_id.as_deref(),
                )
                .await;
        }
        if let Command::AgentTeamWorkerTurns(params) = &envelope.command {
            return self
                .handle_agent_team_worker_turns(
                    command_id,
                    params.clone(),
                    caller_run_id.as_deref(),
                )
                .await;
        }
        if let Command::AgentTeamWorkerListEvents(params) = &envelope.command {
            return self
                .handle_agent_team_worker_list_events(command_id, params.clone())
                .await;
        }
        if let Command::ThreadArtifactList(params) = &envelope.command {
            return self
                .handle_thread_artifact_list(command_id, params.clone())
                .await;
        }
        if let Command::AgentTeamPlaybookList(params) = &envelope.command {
            return self
                .handle_agent_team_playbook_list(command_id, params.clone())
                .await;
        }
        if let Command::AgentTeamPlaybookRunList(params) = &envelope.command {
            return self
                .handle_agent_team_playbook_run_list(command_id, params.clone())
                .await;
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
        // A cross-provider handoff plan is snapshotted before the write transaction opens; the
        // fast-model generation itself runs later inside the turn worker and settles a second card
        // transaction, so no provider I/O ever holds the serial actor or the single writer.
        let prepared_handoff = match &envelope.command {
            Command::MessageSubmit(params) => self.prepare_handoff(params).await?,
            _ => None,
        };
        // Terminal seals sync and rename staging blobs, so they run before the write transaction
        // opens and never hold SQLite or the hot-buffer lock during filesystem I/O.
        let prepared_cancel = match &envelope.command {
            Command::TurnCancel {
                thread_id, turn_id, ..
            } => Some(
                self.prepare_terminal_outputs(thread_id, turn_id, TerminalSealMode::Prefix)
                    .await,
            ),
            _ => None,
        };
        let prepared_restart = match &envelope.command {
            Command::MessageSubmit(params) => {
                self.prepare_restart_outputs_for_message(params).await
            }
            Command::QueuedTurnPromoteToSteer { thread_id, turn_id } => {
                self.prepare_restart_outputs_for_promote(thread_id, turn_id)
                    .await
            }
            _ => None,
        };
        // Snapshot provider sessions before the rows disappear; the actual close is dispatched
        // detached only after the delete transaction commits.
        let prepared_thread_close = match &envelope.command {
            Command::ThreadDelete { thread_id } | Command::ThreadCleanup { thread_id, .. } => {
                self.prepare_thread_session_close(thread_id).await
            }
            _ => None,
        };
        let prepared_agent_team_worktrees = match &envelope.command {
            Command::ThreadDelete { thread_id } => {
                match agent_team::load_orphaned_agent_team_worktrees(&self.storage, thread_id).await
                {
                    Ok(workspaces) => workspaces,
                    Err(error) => {
                        tracing::warn!(
                            %thread_id,
                            %error,
                            "listing Agent Team worktrees for thread deletion failed"
                        );
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        };
        let prepared_project_closes = match &envelope.command {
            Command::ProjectDelete { project_id } => {
                self.prepare_project_session_closes(project_id).await
            }
            _ => Vec::new(),
        };
        let prepared_archive = match &envelope.command {
            Command::ThreadArchive { thread_id } => {
                Some(self.prepare_thread_archive(thread_id).await?)
            }
            _ => None,
        };
        let mut transaction = self.storage.begin_write().await?;
        let mut responded_approval: Option<String> = None;
        let mut outcome = match envelope.command {
            Command::MessageSubmit(params) => {
                Box::pin(self.plan_message_submit(
                    &mut transaction,
                    params,
                    now,
                    prepared_handoff,
                    prepared_restart,
                    None,
                ))
                .await?
            }
            Command::TurnCancel {
                thread_id,
                turn_id,
                hold_queue,
            } => {
                self.plan_turn_cancel(
                    &mut transaction,
                    &thread_id,
                    &turn_id,
                    hold_queue,
                    prepared_cancel,
                    now,
                )
                .await?
            }
            Command::QueuedTurnCancel { thread_id, turn_id } => {
                self.plan_queued_turn_delete(&mut transaction, &thread_id, &turn_id, now)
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
            | Command::BackgroundTaskCancel { .. }
            | Command::ThreadCreate(_)
            | Command::ThreadIsolate { .. }
            | Command::WorkspaceMerge { .. }
            | Command::WorkspaceClean { .. }
            | Command::WorkspaceFinish { .. }
            | Command::WorkspaceCommit { .. }
            | Command::WorkspacePush { .. }
            | Command::WorkspaceReopen { .. }
            | Command::WorkspaceSetupRetry { .. }
            | Command::CheckpointRestore { .. }
            | Command::CheckpointUndoRestore { .. }
            | Command::QuickActionRun { .. }
            | Command::ActionApprovalRespond { .. } => not_handled_by_runtime(),
            Command::AgentTeamAgentUpsert(params) => {
                self.plan_agent_team_agent_upsert(&mut transaction, params, now)
                    .await?
            }
            Command::AgentTeamAgentReset(params) => {
                self.plan_agent_team_agent_reset(&mut transaction, params)
                    .await?
            }
            Command::AgentTeamAgentDelete(params) => {
                self.plan_agent_team_agent_delete(&mut transaction, params)
                    .await?
            }
            Command::AgentTeamWorkerSpawn(params) => {
                self.plan_agent_team_worker_spawn(&mut transaction, params, now, caller_run_id)
                    .await?
            }
            Command::AgentTeamWorkerSteer(params) => {
                self.plan_agent_team_worker_steer(
                    &mut transaction,
                    params,
                    now,
                    caller_run_id.as_deref(),
                )
                .await?
            }
            Command::AgentTeamWorkerFollowup(params) => {
                self.plan_agent_team_worker_followup(
                    &mut transaction,
                    params,
                    now,
                    caller_run_id.as_deref(),
                )
                .await?
            }
            Command::AgentTeamWorkerCancel(params) => {
                self.plan_agent_team_worker_cancel(
                    &mut transaction,
                    params,
                    now,
                    caller_run_id.as_deref(),
                )
                .await?
            }
            Command::AgentTeamWorkerRetry(params) => {
                self.plan_agent_team_worker_retry(
                    &mut transaction,
                    params,
                    now,
                    caller_run_id.as_deref(),
                )
                .await?
            }
            Command::AgentTeamWorkerHandoff(params) => {
                self.plan_agent_team_worker_handoff(
                    &mut transaction,
                    params,
                    now,
                    caller_run_id.as_deref(),
                )
                .await?
            }
            Command::AgentTeamPolicyUpdate(params) => {
                self.plan_agent_team_policy_update(&mut transaction, params, now)
                    .await?
            }
            Command::AgentTeamPlaybookRunStart(params) => {
                Box::pin(self.plan_agent_team_playbook_run_start(&mut transaction, params, now))
                    .await?
            }
            Command::AgentTeamPlaybookRunAdvance(params) => {
                Box::pin(self.plan_agent_team_playbook_run_advance(&mut transaction, params, now))
                    .await?
            }
            Command::AgentTeamPlaybookRunCancel(params) => {
                Box::pin(self.plan_agent_team_playbook_run_cancel(&mut transaction, params, now))
                    .await?
            }
            Command::ThreadArtifactUpsert(params) => {
                self.plan_thread_artifact_upsert(&mut transaction, params, now)
                    .await?
            }
            Command::ThreadArtifactSaveDocument(params) => {
                self.plan_thread_artifact_save_document(&mut transaction, params, now)
                    .await?
            }
            Command::ThreadArtifactSetPinned(params) => {
                self.plan_thread_artifact_set_pinned(&mut transaction, params, now)
                    .await?
            }
            Command::ThreadArtifactDelete(params) => {
                self.plan_thread_artifact_delete(&mut transaction, params, now)
                    .await?
            }
            Command::ThreadSetTeamMode(params) => {
                self.plan_thread_set_team_mode(&mut transaction, params, now)
                    .await?
            }
            Command::ThreadPromoteToOrchestrator(params) => {
                self.plan_thread_promote_to_orchestrator(&mut transaction, params, now)
                    .await?
            }
            Command::AgentTeamWorkerReplyDecision(params) => {
                self.plan_agent_team_worker_reply_decision(&mut transaction, params, now)
                    .await?
            }
            Command::AgentTeamAgentList(_)
            | Command::AgentTeamAgentPreviewPrompt(_)
            | Command::AgentTeamWorkerHistory(_)
            | Command::AgentTeamWorkerTurns(_)
            | Command::AgentTeamWorkerListEvents(_)
            | Command::AgentTeamPlaybookList(_)
            | Command::AgentTeamPlaybookRunList(_)
            | Command::ThreadArtifactList(_)
            | Command::AgentTeamWorktreeMerge(_)
            | Command::AgentTeamWorktreeDiscard(_)
            | Command::GlobalSubscribe
            | Command::SessionPing
            | Command::Unknown => not_handled_by_runtime(),
            Command::ThreadRename { thread_id, title } => {
                self.plan_thread_rename(&mut transaction, &thread_id, title, now)
                    .await?
            }
            Command::ThreadArchive { thread_id } => {
                self.plan_thread_archive(
                    &mut transaction,
                    &thread_id,
                    prepared_archive.unwrap_or_default(),
                    now,
                )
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
            Command::ThreadCleanup {
                thread_id,
                archived_before,
            } => {
                self.plan_thread_cleanup(&mut transaction, &thread_id, archived_before)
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
                self.plan_queued_turn_promote(
                    &mut transaction,
                    &thread_id,
                    &turn_id,
                    prepared_restart,
                    now,
                )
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
            Command::WorkspaceSetupSkip {
                project_id,
                workspace_id,
            } => {
                self.plan_workspace_setup_skip(&mut transaction, &project_id, &workspace_id, now)
                    .await?
            }
            Command::ReviewNoteCreate {
                workspace_id,
                path,
                side,
                start_line,
                end_line,
                snippet,
                body,
            } => {
                self.plan_review_note_create(
                    &mut transaction,
                    review_notes::ReviewNoteCreate {
                        workspace_id,
                        path,
                        side,
                        start_line,
                        end_line,
                        snippet,
                        body,
                    },
                    now,
                )
                .await?
            }
            Command::ReviewNoteUpdate {
                note_id,
                body,
                status,
                start_line,
                end_line,
                snippet,
            } => {
                self.plan_review_note_update(
                    &mut transaction,
                    review_notes::ReviewNoteUpdate {
                        note_id,
                        body,
                        status,
                        start_line,
                        end_line,
                        snippet,
                    },
                    now,
                )
                .await?
            }
            Command::ReviewNoteDelete { note_id } => {
                self.plan_review_note_delete(&mut transaction, note_id)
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
        let host_events = std::mem::take(&mut outcome.host_events);
        self.publish_host_events(host_events);
        let mut actions = std::mem::take(&mut outcome.actions);
        if outcome.status == CommandStatus::Accepted {
            if let Some((provider, session_id)) = prepared_thread_close {
                actions.push(Action::CloseProviderSession {
                    provider,
                    session_id,
                });
            }
            for (provider, session_id) in prepared_project_closes {
                actions.push(Action::CloseProviderSession {
                    provider,
                    session_id,
                });
            }
        }
        Box::pin(self.execute(actions)).await;
        if outcome.status == CommandStatus::Accepted {
            for orphan in prepared_agent_team_worktrees {
                match self
                    .ports
                    .git
                    .remove_worktree(&orphan.project_id, Path::new(&orphan.worktree_path), true)
                    .await
                {
                    Ok(()) => {
                        if let Err(error) = agent_team::mark_agent_team_workspace_cleaned(
                            &self.storage,
                            &orphan.workspace_id,
                            crate::now_ms(),
                        )
                        .await
                        {
                            tracing::warn!(
                                workspace_id = %orphan.workspace_id,
                                %error,
                                "marking a deleted thread's agent-team workspace cleaned failed"
                            );
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            workspace_id = %orphan.workspace_id,
                            %error,
                            "cleaning a deleted thread's Agent Team worktree failed"
                        );
                    }
                }
            }
        }

        Ok(CommandResponse {
            command_id,
            status: outcome.status,
            data: outcome.data,
            error: outcome.error,
        })
    }

    /// Hand one committed event to external hooks and built-in subscribers in one dispatch.
    ///
    /// Both run inside the command transaction, so the event and the work it schedules commit
    /// together. External hooks enqueue `run_hook` on the dedicated hook outbox; built-in
    /// subscribers keep their original outbox effects and dedupe keys, and any post-commit action
    /// they schedule (a background task completion wake) is returned to the caller to execute only
    /// after the commit. Derived hook events are returned so the caller can publish them to
    /// built-in event subscribers only after the transaction commits.
    async fn dispatch_committed_event(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        tracker: &mut HookTrackerView,
        thread_id: &str,
        seq: i64,
        event: &ServerEvent,
        now: i64,
    ) -> Result<(Vec<HookEvent>, Vec<Action>), CoreError> {
        let derived = self
            .hooks
            .enqueue_in_tx(
                transaction,
                &self.hook_outbox,
                tracker,
                thread_id,
                seq,
                event,
                now,
            )
            .await?;
        let actions = self
            .dispatch_builtin_subscribers(transaction, event, &derived, now)
            .await?;
        Ok((derived, actions))
    }

    /// Dispatch one committed event and its derived hook events to every matching built-in
    /// subscriber through the single built-in subscriber table.
    ///
    /// Subscribers run in table order inside the event's transaction: effects that enqueue outbox
    /// work write it in that transaction, and a completion wake is returned as an action for the
    /// caller to execute after the commit.
    async fn dispatch_builtin_subscribers(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        event: &ServerEvent,
        derived: &[HookEvent],
        now: i64,
    ) -> Result<Vec<Action>, CoreError> {
        let mut actions = Vec::new();
        for subscriber in BUILTIN_SUBSCRIBERS {
            if !subscriber.effect.observes(event, derived) {
                continue;
            }
            match subscriber.effect {
                BuiltinEffect::TurnCompletedEffects => {
                    self.enqueue_turn_completed_effects(transaction, event, now)
                        .await?;
                }
                BuiltinEffect::BackgroundTaskFinishedWake => {
                    if let ServerEvent::BackgroundTaskUpdated { task } = event
                        && task.wake_policy == BackgroundTaskWakePolicy::OnCompletion
                        && matches!(
                            task.status,
                            BackgroundTaskStatus::Completed
                                | BackgroundTaskStatus::Failed
                                | BackgroundTaskStatus::Cancelled
                        )
                    {
                        actions.push(Action::NotifyBackgroundTask {
                            task: Box::new(task.clone()),
                            force: false,
                        });
                    }
                }
            }
        }
        Ok(actions)
    }

    /// Schedule the built-in effects of one completed turn.
    ///
    /// A completed turn captures one checkpoint and refreshes the pull-request stack unless the
    /// thread belongs to the hidden No Project space. The first completed turn also supplies the
    /// text for a locally derived title at zero token cost. These effects are internal subscribers,
    /// never `hooks.toml` entries, and keep their original outbox types and dedupe keys.
    async fn enqueue_turn_completed_effects(
        &self,
        transaction: &mut Transaction<'_, Sqlite>,
        event: &ServerEvent,
        _now: i64,
    ) -> Result<(), CoreError> {
        let ServerEvent::TurnCompleted { turn } = event else {
            return Ok(());
        };
        if turn.origin == Some(TurnOrigin::DelegationRecord) {
            return Ok(());
        }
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
        let placeholder_branch: Option<String> = sqlx::query_scalar(
            "SELECT w.branch_name FROM proj_threads t \
             JOIN proj_workspaces w ON w.workspace_id = t.workspace_id \
             WHERE t.thread_id = ? AND w.kind = 'worktree' AND w.status = 'active'",
        )
        .bind(&turn.thread_id)
        .fetch_optional(&mut **transaction)
        .await?;
        if placeholder_branch
            .as_deref()
            .is_some_and(|branch| is_placeholder_branch_name(&turn.thread_id, branch))
        {
            self.outbox
                .enqueue_in_tx(
                    transaction,
                    "gen_branch_name",
                    Some(&turn.turn_id),
                    json!({ "thread_id": turn.thread_id.clone() }),
                    BRANCH_NAME_RETRIES,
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
        let mut hook_events = Vec::new();
        let mut builtin_actions = Vec::new();
        // Transition detection derives against a transaction-local tracker; the shared tracker is
        // only replaced after the commit below, so a rolled-back command can derive again.
        let mut tracker_view = self.hooks.begin_tracker_view().await;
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
            let (derived, actions) = self
                .dispatch_committed_event(
                    &mut transaction,
                    &mut tracker_view,
                    thread_id,
                    seq,
                    &event,
                    now,
                )
                .await?;
            hook_events.extend(derived);
            builtin_actions.extend(actions);
            envelopes.push(EventEnvelope {
                seq,
                stream_id: thread_stream_id(thread_id),
                event,
                hook_event_id: None,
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
        self.hooks.commit_tracker_view(tracker_view);

        for envelope in envelopes {
            self.bus.set_committed_seq(thread_id, envelope.seq);
            self.bus.broadcast(envelope);
        }
        // Built-in subscribers observe derived hook events only after the command committed; a
        // rolled-back or failed transaction returns above without reaching this broadcast.
        self.hooks.publish_events(&hook_events);
        self.hook_outbox.wake();
        self.apply_committed_turn_state(events);
        // Built-in post-commit actions can re-enter `finalize` through another event path, so the
        // call is boxed to keep the async future finite.
        Box::pin(self.execute(builtin_actions)).await;
        Ok(())
    }

    /// Update the in-memory active-turn table only after the transaction committed.
    fn apply_committed_turn_state(&self, events: &[(&'static str, ServerEvent)]) {
        let mut ended_turns = Vec::new();
        let mut deleted_threads = Vec::new();
        let mut archived_threads = Vec::new();
        let mut clear_all = false;
        {
            let mut active = self.active_turns.lock_or_recover();
            for (_, event) in events {
                match event {
                    ServerEvent::TurnStarted { turn } => {
                        let generation =
                            active.get(&turn.turn_id).map_or(0, |meta| meta.generation);
                        active.insert(
                            turn.turn_id.clone(),
                            ActiveTurnMeta {
                                thread_id: turn.thread_id.clone(),
                                ordinal: turn.ordinal,
                                status: turn.status,
                                generation,
                                provider: turn.provider.clone(),
                            },
                        );
                    }
                    ServerEvent::TurnCompleted { turn } => {
                        active.remove(&turn.turn_id);
                        ended_turns.push((turn.turn_id.clone(), turn.status));
                    }
                    ServerEvent::TurnUpdated { turn } => {
                        if support::is_active(turn.status) {
                            let generation =
                                active.get(&turn.turn_id).map_or(0, |meta| meta.generation);
                            active.insert(
                                turn.turn_id.clone(),
                                ActiveTurnMeta {
                                    thread_id: turn.thread_id.clone(),
                                    ordinal: turn.ordinal,
                                    status: turn.status,
                                    generation,
                                    provider: turn.provider.clone(),
                                },
                            );
                        } else {
                            active.remove(&turn.turn_id);
                            ended_turns.push((turn.turn_id.clone(), turn.status));
                        }
                    }
                    ServerEvent::ThreadDeleted { thread_id } => {
                        active.retain(|_, meta| &meta.thread_id != thread_id);
                        deleted_threads.push(thread_id.clone());
                    }
                    ServerEvent::ThreadUpdated { thread } if thread.archived_at.is_some() => {
                        archived_threads.push(thread.thread_id.clone());
                    }
                    ServerEvent::ProjectDeleted { .. } => {
                        active.clear();
                        clear_all = true;
                    }
                    _ => {}
                }
            }
        }
        for (turn_id, status) in ended_turns {
            self.internal_hooks.expire_turn(&turn_id);
            if matches!(status, TurnStatus::Completed | TurnStatus::Failed) {
                // A completed or failed turn releases only its provider-managed ownership: pending
                // provider-job candidates outlive the turn so an in-flight job can still be admitted.
                self.clear_provider_managed_tasks_for_turn(&turn_id);
            } else {
                // Cancelled or interrupted turns leave no background task supervision behind.
                self.clear_background_state_for_turn(&turn_id);
            }
        }
        let mut cancelled_wakes = Vec::new();
        for thread_id in deleted_threads {
            self.clear_pending_background_jobs_for_thread(&thread_id);
            self.internal_hooks.expire_thread(&thread_id);
            cancelled_wakes.extend(self.take_pending_provider_wakes_for_thread(&thread_id));
        }
        for thread_id in archived_threads {
            self.clear_pending_background_jobs_for_thread(&thread_id);
            self.internal_hooks.expire_thread(&thread_id);
            cancelled_wakes.extend(self.take_pending_provider_wakes_for_thread(&thread_id));
        }
        if clear_all {
            self.clear_all_pending_background_jobs();
            self.internal_hooks.clear_background_notify();
            cancelled_wakes.extend(self.take_all_pending_provider_wakes());
            self.provider_managed_tasks.lock_or_recover().clear();
        }
        self.cancel_provider_wakes(cancelled_wakes);
    }

    fn set_active_turn_generation(&self, turn: &Turn, generation: u64) {
        let mut active = self.active_turns.lock_or_recover();
        active.insert(
            turn.turn_id.clone(),
            ActiveTurnMeta {
                thread_id: turn.thread_id.clone(),
                ordinal: turn.ordinal,
                status: turn.status,
                generation,
                provider: turn.provider.clone(),
            },
        );
    }

    async fn persist_settled_handoff(&self, handoff: SettledHandoff) -> Result<bool, CoreError> {
        let valid = {
            let active = self.active_turns.lock_or_recover();
            active.get(&handoff.turn_id).is_some_and(|meta| {
                meta.generation == handoff.generation
                    && meta.thread_id == handoff.thread_id
                    && !is_terminal(meta.status)
            })
        };
        if !valid {
            return Ok(false);
        }
        let now = crate::now_ms();
        let prepared = PreparedHandoff {
            previous_provider: handoff.previous_provider,
            next_provider: handoff.next_provider,
            summary: handoff.summary,
            source: handoff.source,
        };
        let activity = handoff_activity(&handoff.thread_id, &handoff.turn_id, &prepared, now);
        let transaction = self.storage.begin_write().await?;
        self.finalize(
            transaction,
            &handoff.thread_id,
            &[("activity", ServerEvent::Activity { activity })],
            None,
            now,
        )
        .await?;
        Ok(true)
    }

    async fn dispatch_action(
        &self,
        thread: Thread,
        turn: Turn,
        cwd: PathBuf,
        handoff: Option<HandoffPlan>,
        host_restart_continuation: bool,
        start_semaphore: Option<Arc<tokio::sync::Semaphore>>,
    ) {
        let generation = self.supervisor.allocate_generation();
        let turn_id = turn.turn_id.clone();
        self.set_active_turn_generation(&turn, generation);
        if let Err(error) = self
            .supervisor
            .start_worker(crate::runtime::supervisor::WorkerLaunch {
                generation,
                thread,
                turn,
                cwd,
                handoff,
                host_restart_continuation,
                start_semaphore,
            })
        {
            tracing::warn!(%turn_id, %error, "turn dispatch failed");
        }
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

    /// Publish committed host-scoped frames on the host stream after the transaction committed.
    fn publish_host_events(&self, events: Vec<ServerEvent>) {
        let host_id = self.host_id.as_deref().unwrap_or("local");
        let stream_id = format!("host:{host_id}");
        for event in events {
            self.bus.broadcast(EventEnvelope {
                seq: 0,
                stream_id: stream_id.clone(),
                event,
                hook_event_id: None,
            });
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
        let mut transaction = self.storage.begin_write().await?;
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
        let mut transaction = self.storage.begin_write().await?;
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

    /// Validate one notify-hook registration and queue it for its turn.
    pub(super) async fn register_background_task_notify_hook(
        &self,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<(), CoreError> {
        if self.storage.get_thread(thread_id).await?.is_none() {
            return Err(CoreError::NotFound);
        }
        let Some(turn) = self.storage.get_turn(turn_id).await? else {
            return Err(CoreError::NotFound);
        };
        if turn.thread_id != thread_id {
            return Err(CoreError::InvalidState(format!(
                "turn `{turn_id}` does not belong to thread `{thread_id}`"
            )));
        }
        if is_terminal(turn.status) {
            return Err(CoreError::InvalidState(format!(
                "turn `{turn_id}` is already terminal"
            )));
        }
        self.internal_hooks
            .register_background_notify(thread_id, turn_id);
        Ok(())
    }

    /// Persist and publish one host-owned preview service task for an existing thread.
    ///
    /// The synthetic `host-service:<task_id>` turn identifier keeps the task out of per-turn
    /// close, cancel and wake queries, and the task never exceeds `Running` on its own.
    async fn register_host_service_task(
        &self,
        thread_id: String,
        title: String,
        service_url: String,
    ) -> Result<BackgroundTaskSummary, CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        if load_thread(&mut transaction, &thread_id).await?.is_none() {
            return Err(CoreError::NotFound);
        }
        let task_id = uuid::Uuid::now_v7().to_string();
        let task = BackgroundTaskSummary {
            task_id: task_id.clone(),
            thread_id: thread_id.clone(),
            turn_id: format!("host-service:{task_id}"),
            turn_ordinal: None,
            kind: BackgroundTaskKind::LocalService,
            source: BackgroundTaskSource::HostService,
            status: BackgroundTaskStatus::Running,
            title: background_tasks::bounded_title(&title),
            badge: Some("Host preview".to_owned()),
            command: None,
            cwd: None,
            output_preview: None,
            output_blob_sha256: None,
            output_truncated: false,
            exit_code: None,
            returned_to_session: false,
            can_cancel: false,
            class: BackgroundTaskClass::HostService,
            wake_policy: BackgroundTaskWakePolicy::Never,
            service_url: Some(service_url),
            service_ready: true,
            started_at: now,
            finished_at: None,
            updated_at: now,
        };
        Storage::upsert_background_task_in_tx(&mut transaction, &task).await?;
        let events = vec![(
            "background_task_updated",
            ServerEvent::BackgroundTaskUpdated { task: task.clone() },
        )];
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        Ok(task)
    }

    /// Converge one host-owned preview service task to `Completed` or `Cancelled`.
    ///
    /// `service_ready` stays as recorded: the preview listener is still alive, while the task
    /// status carries the fact that its grant ended. An already terminal task returns `Ok(None)`
    /// and publishes nothing.
    async fn finish_host_service_task(
        &self,
        task_id: String,
        status: BackgroundTaskStatus,
    ) -> Result<Option<BackgroundTaskSummary>, CoreError> {
        if !matches!(
            status,
            BackgroundTaskStatus::Completed | BackgroundTaskStatus::Cancelled
        ) {
            return Err(CoreError::InvalidState(format!(
                "host service task `{task_id}` can only finish as completed or cancelled"
            )));
        }
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let Some(mut task) = Storage::get_background_task_in_tx(&mut transaction, &task_id).await?
        else {
            return Err(CoreError::NotFound);
        };
        if task.status != BackgroundTaskStatus::Running {
            return Ok(None);
        }
        task.status = status;
        task.finished_at = Some(now);
        task.updated_at = now;
        task.can_cancel = false;
        Storage::upsert_background_task_in_tx(&mut transaction, &task).await?;
        let thread_id = task.thread_id.clone();
        let events = vec![(
            "background_task_updated",
            ServerEvent::BackgroundTaskUpdated { task: task.clone() },
        )];
        self.finalize(transaction, &thread_id, &events, None, now)
            .await?;
        Ok(Some(task))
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
            let mut transaction = self.storage.begin_write().await?;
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
                self.dispatch_action(
                    *thread,
                    *turn,
                    cwd,
                    handoff,
                    host_restart_continuation,
                    Some(self.resume_semaphore.clone()),
                )
                .await;
                resumed += 1;
            }
        }
        Ok(resumed)
    }

    async fn execute(&self, actions: Vec<Action>) {
        let mut spawned_close = false;
        for action in actions {
            match action {
                Action::Dispatch {
                    thread,
                    turn,
                    cwd,
                    handoff,
                    host_restart_continuation,
                } => {
                    Box::pin(self.dispatch_action(
                        *thread,
                        *turn,
                        cwd,
                        handoff,
                        host_restart_continuation,
                        None,
                    ))
                    .await;
                }
                Action::Steer { turn_id, input } => {
                    self.supervisor.request_steer(&turn_id, input);
                }
                Action::Cancel { turn_id } => {
                    self.supervisor.request_cancel(&turn_id);
                }
                Action::ResolveApproval {
                    request_id,
                    kind,
                    decision,
                } => {
                    // The turn's worker answers the provider through the call that matches the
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
                    // Closing a replaced or deleted session is best-effort and dispatched detached:
                    // the command has already committed and a slow provider must not block the actor.
                    let providers = self.providers.clone();
                    spawned_close = true;
                    tokio::spawn(async move {
                        match providers.get(&provider) {
                            Some(adapter) => {
                                if let Err(error) = adapter.close_session(&session_id).await {
                                    tracing::warn!(
                                        %provider,
                                        %session_id,
                                        %error,
                                        "closing the provider session failed"
                                    );
                                }
                            }
                            None => tracing::warn!(
                                %provider,
                                %session_id,
                                "no adapter registered to close the provider session"
                            ),
                        }
                    });
                }
                Action::CancelWake { provider, wake_key } => {
                    let providers = self.providers.clone();
                    tokio::spawn(async move {
                        if let Some(adapter) = providers.get(&provider)
                            && let Err(error) = adapter.cancel_wake(&wake_key).await
                        {
                            tracing::debug!(
                                %provider,
                                %wake_key,
                                %error,
                                "cancelling a pending provider wake failed"
                            );
                        }
                    });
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
                Action::PollSetupCompletion { workspace_id } => {
                    let quick_action = self.ports.quick_action.clone();
                    let requests = self.requests.clone();
                    tokio::spawn(async move {
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
                        loop {
                            tokio::time::sleep(Duration::from_millis(150)).await;
                            match quick_action.has_running_pty(&workspace_id).await {
                                Ok(false) => break,
                                Ok(true) if tokio::time::Instant::now() < deadline => {}
                                Ok(true) => break,
                                Err(_) => break,
                            }
                        }
                        let _ = requests
                            .send(RuntimeRequest::WorkspaceSetupSettled { workspace_id })
                            .await;
                    });
                }
                Action::DrainThread { thread_id } => {
                    // Re-enter through the actor channel so the drain commits on a later loop turn
                    // instead of recursing through `execute` while this action list is still live.
                    if let Err(error) = self
                        .requests
                        .try_send(RuntimeRequest::TurnSlotReleased { thread_id })
                    {
                        use tokio::sync::mpsc::error::TrySendError;
                        match error {
                            TrySendError::Full(request) => {
                                let requests = self.requests.clone();
                                tokio::spawn(async move {
                                    let _ = requests.send(request).await;
                                });
                            }
                            TrySendError::Closed(_) => {}
                        }
                    }
                }
                Action::AgentTeamSteer { worker_id, text } => {
                    self.supervisor.steer_agent_team(&worker_id, &text);
                }
                Action::AgentTeamCancel { worker_id } => {
                    self.supervisor.cancel_agent_team(&worker_id);
                }
                Action::AgentTeamRespondApproval {
                    worker_id,
                    request_id,
                    decision,
                } => {
                    self.supervisor
                        .respond_agent_team_approval(&worker_id, &request_id, decision);
                }
                Action::ReleaseAgentTeamApprovals {
                    thread_id,
                    approvals,
                } => {
                    for approval in &approvals {
                        let request_id = approval
                            .approval_id
                            .split_once(':')
                            .map(|(_, request)| request)
                            .unwrap_or(&approval.approval_id);
                        self.router.cancel(request_id);
                    }
                    let ids: Vec<String> = approvals
                        .iter()
                        .map(|approval| approval.approval_id.clone())
                        .collect();
                    self.bus.remove_pending_approvals(&thread_id, &ids);
                }
                Action::AgentTeamDispatch { worker_id } => {
                    if let Err(error) =
                        Box::pin(self.dispatch_agent_team_worker_by_id(&worker_id)).await
                    {
                        tracing::warn!(%worker_id, %error, "dispatching Agent Team worker failed");
                    }
                }
                Action::DrainAgentTeamQueue { thread_id } => {
                    if let Err(error) = Box::pin(self.schedule_agent_team_queue(&thread_id)).await {
                        tracing::warn!(
                            %thread_id,
                            %error,
                            "promoting queued Agent Team child runs failed"
                        );
                    }
                }
                Action::NotifyBackgroundTask { task, force } => {
                    if let Err(error) = Box::pin(self.enqueue_background_task_notify_wake(
                        &task,
                        crate::now_ms(),
                        force,
                    ))
                    .await
                    {
                        tracing::warn!(
                            task_id = %task.task_id,
                            %error,
                            "enqueueing a background task notification wake failed"
                        );
                    }
                }
                Action::AgentTeamDispatchWake { thread, turn, cwd } => {
                    Box::pin(self.dispatch_action(*thread, *turn, cwd, None, false, None)).await;
                }
                Action::AgentTeamPlaybookMerge {
                    thread_id,
                    worker_id,
                } => {
                    // Non-blocking: external merges run in a spawned task and need the actor free to
                    // settle their reply, so this dispatch must never await the response oneshot.
                    let (reply, _response) = oneshot::channel();
                    Box::pin(self.handle_agent_team_worktree_merge_command(
                        uuid::Uuid::now_v7().to_string(),
                        braid_protocol::rpc::AgentTeamWorktreeMergeParams {
                            thread_id,
                            worker_id,
                        },
                        None,
                        true,
                        reply,
                    ))
                    .await;
                }
                Action::AgentTeamDeliverVerify {
                    thread_id,
                    playbook_run_id,
                } => {
                    let storage = self.storage.clone();
                    let requests = self.requests.clone();
                    tokio::spawn(async move {
                        if let Err(error) = run_agent_team_deliver_verify(
                            storage,
                            requests,
                            thread_id,
                            playbook_run_id,
                        )
                        .await
                        {
                            tracing::warn!(%error, "running Agent Team deliver verification failed");
                        }
                    });
                }
            }
        }
        if spawned_close {
            // Let a fast fake or local adapter finish its synchronous close before the receipt is
            // returned while a slow close remains detached from the actor path.
            tokio::task::yield_now().await;
        }
    }
}

impl Actor {
    async fn handle_agent_team_submit_plan(
        &self,
        request: SubmitOrchestratorPlanRequest,
    ) -> Result<Value, CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let mut outcome =
            Box::pin(self.submit_orchestrator_plan_in_tx(&mut transaction, request, now)).await?;
        if outcome.status != CommandStatus::Accepted {
            transaction.rollback().await?;
            let error = outcome.error.take().unwrap_or(ErrorBody {
                code: ErrorCode::InvalidState,
                message: "plan submission was rejected".to_owned(),
                detail: None,
            });
            return Err(match error.code {
                ErrorCode::NotFound => CoreError::NotFound,
                ErrorCode::ValidationFailed | ErrorCode::InvalidRequest => {
                    CoreError::InvalidInput(error.message)
                }
                _ => CoreError::InvalidState(error.message),
            });
        }
        let events = std::mem::take(&mut outcome.events);
        let actions = std::mem::take(&mut outcome.actions);
        let data = outcome.data.clone();
        let outcome_thread = outcome.thread_id.clone();
        self.finalize(transaction, &outcome_thread, &events, None, now)
            .await?;
        self.execute(actions).await;
        Ok(data)
    }

    async fn handle_agent_team_deliver_verify_ready(
        &self,
        thread_id: &str,
        playbook_run_id: &str,
        all_passed: bool,
        results: &[braid_protocol::agent_team::AgentTeamVerificationResult],
    ) -> Result<(), CoreError> {
        let now = crate::now_ms();
        let mut transaction = self.storage.begin_write().await?;
        let progression = Box::pin(self.advance_playbook_after_deliver_verify_in_tx(
            &mut transaction,
            thread_id,
            playbook_run_id,
            all_passed,
            results,
            now,
        ))
        .await?;
        let events = progression.events;
        let actions = progression.actions;
        self.finalize(transaction, thread_id, &events, None, now)
            .await?;
        self.execute(actions).await;
        Ok(())
    }
}

/// Run the global post-merge verification commands for one orchestrator-delivery run.
async fn run_agent_team_deliver_verify(
    storage: Storage,
    requests: mpsc::Sender<RuntimeRequest>,
    thread_id: String,
    playbook_run_id: String,
) -> Result<(), CoreError> {
    let workers = storage.list_agent_team_workers(&thread_id).await?;
    let mut commands: Vec<String> = Vec::new();
    let mut exit_codes: std::collections::BTreeMap<String, Vec<i32>> =
        std::collections::BTreeMap::new();
    for worker in &workers {
        if worker.playbook_run_id.as_deref() != Some(playbook_run_id.as_str())
            || worker.stage_id.as_deref() != Some("implement")
        {
            continue;
        }
        for command in &worker.task_packet.verify_commands {
            let trimmed = command.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !commands.iter().any(|existing| existing == trimmed) {
                commands.push(trimmed.to_owned());
            }
            if let Some(codes) = worker
                .task_packet
                .verify_exit_codes
                .as_ref()
                .and_then(|map| map.get(command))
                .or_else(|| {
                    worker
                        .task_packet
                        .verify_exit_codes
                        .as_ref()
                        .and_then(|map| map.get(trimmed))
                })
                && !exit_codes.contains_key(trimmed)
            {
                exit_codes.insert(trimmed.to_owned(), codes.clone());
            }
        }
    }
    let cwd = storage
        .thread_workspace_root(&thread_id)
        .await?
        .ok_or_else(|| {
            CoreError::InvalidState("thread workspace has no checkout path".to_owned())
        })?;
    let results = if commands.is_empty() {
        Vec::new()
    } else {
        crate::runtime::agent_team_verification::run_verification_commands_with_exit_codes(
            &commands,
            Path::new(&cwd),
            (!exit_codes.is_empty()).then_some(&exit_codes),
        )
        .await
    };
    let all_passed = results.iter().all(|result| result.passed);
    requests
        .send(RuntimeRequest::AgentTeamDeliverVerifyReady {
            thread_id,
            playbook_run_id,
            all_passed,
            results,
        })
        .await
        .map_err(|_| CoreError::InvalidState("runtime stopped before delivery verify".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_hook_registry_consumes_one_shot_and_expires_by_owner() {
        let hooks = InternalHookRegistry::default();
        hooks.register_background_notify("thread-a", "turn-a");
        hooks.register_background_notify("thread-a", "turn-a");
        hooks.register_background_notify("thread-b", "turn-b");

        assert_eq!(
            hooks.consume_background_notify_policy("thread-a", "turn-a"),
            Some(BackgroundTaskWakePolicy::OnCompletion)
        );
        assert!(hooks.consume_background_notify("thread-a", "turn-a"));
        assert!(!hooks.consume_background_notify("thread-a", "turn-a"));
        assert_eq!(
            hooks.consume_background_notify_policy("thread-a", "turn-missing"),
            None
        );

        hooks.expire_turn("turn-b");
        assert!(!hooks.consume_background_notify("thread-b", "turn-b"));

        hooks.register_background_notify("thread-c", "turn-c");
        hooks.expire_thread("thread-c");
        assert!(!hooks.consume_background_notify("thread-c", "turn-c"));

        hooks.register_background_notify("thread-d", "turn-d");
        hooks.clear_background_notify();
        assert!(!hooks.consume_background_notify("thread-d", "turn-d"));
    }

    #[tokio::test]
    async fn hook_completion_releases_busy_id_after_a_panicked_task() {
        let mut in_flight = JoinSet::new();
        let mut busy = HashSet::from(["panicking".to_owned()]);
        let mut task_hooks = HashMap::new();
        let abort = in_flight.spawn(async { panic!("simulated hook task panic") });
        task_hooks.insert(abort.id(), "panicking".to_owned());
        let joined = in_flight
            .join_next_with_id()
            .await
            .expect("joined task")
            .map(|(task_id, ())| (task_id, ("panicking".to_owned(), Ok(()))));
        assert!(joined.is_err());
        handle_hook_completion(&mut busy, &mut task_hooks, joined);
        assert!(
            !busy.contains("panicking"),
            "a panicked hook task must not keep its hook id busy forever"
        );
        assert!(task_hooks.is_empty());
    }

    #[test]
    fn builtin_subscriber_table_keys_background_wake_on_derived_finished_event() {
        let subscribers = BUILTIN_SUBSCRIBERS
            .iter()
            .filter(|subscriber| {
                matches!(subscriber.effect, BuiltinEffect::BackgroundTaskFinishedWake)
            })
            .count();
        assert_eq!(subscribers, 1);
        let activity = ServerEvent::Activity {
            activity: Activity {
                activity_id: "a".to_owned(),
                thread_id: "t".to_owned(),
                turn_id: None,
                kind: ActivityKind::AuthRequired,
                summary: "test".to_owned(),
                payload: json!({}),
                created_at: 0,
            },
        };
        assert!(!BuiltinEffect::BackgroundTaskFinishedWake.observes(&activity, &[]));
        let finished = [crate::runtime::hooks::sample_event(
            HookEventKind::BackgroundTaskFinished,
            None,
        )];
        assert!(BuiltinEffect::BackgroundTaskFinishedWake.observes(&activity, &finished));
        assert!(!BuiltinEffect::TurnCompletedEffects.observes(&activity, &finished));
    }
}
