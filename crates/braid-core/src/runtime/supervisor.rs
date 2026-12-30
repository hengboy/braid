//! At-most-once supervision of live provider turns.
//!
//! Long-lived agent work is never retried through the outbox: a turn either finishes, fails or is
//! cancelled inside this supervisor, and a host restart converts whatever survived into an
//! interrupted turn before any connection is accepted. The supervisor owns the adapter handles,
//! forwards normalised events to the runtime sink, and bridges persisted approval decisions back to
//! the turn that is blocked on them.

use crate::sync::MutexRecovery;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use braid_protocol::agent_team::{
    AgentTeamPermissionPolicy, AgentTeamWorkerStatus, AgentTeamWorkerSummary,
};
use braid_protocol::domain::{
    Approval, ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, ApprovalStatus,
    BackgroundTaskStatus, BackgroundTaskSummary, BackgroundTaskWakePolicy, InteractionMode,
    PermissionMode, ServerEvent, SubagentStatus, Thread, ThreadTeamMode, Turn, TurnOrigin,
    TurnStatus, UserMessage,
};
use braid_protocol::rpc::EventEnvelope;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Row, Sqlite};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, JoinSet};

use crate::blob_store::BlobStore;
use crate::error::CoreError;
use crate::ports::{
    AdapterError, NormalizedAgentEvent, ORCHESTRATOR_LEADER_INSTRUCTIONS, ProviderAdapter,
    ProviderRegistry, SteerAck, SteerInput, TURN_INSTRUCTIONS, TurnContext, TurnHandle,
    UserInputAnswers,
};
use crate::runtime::approval_router::ApprovalRouter;
use crate::runtime::event_bus::{EventBus, thread_stream_id};
use crate::runtime::handoff;
use crate::runtime::hooks::{HookEvent, HookRegistry};
use crate::runtime::hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
use crate::runtime::subagents;
use crate::runtime::worker::OutboxWorker;
use crate::runtime::{HandoffPlan, RuntimeSink, SettledHandoff, parse_turn_status};
use crate::storage::agent_team::{AGENT_TEAM_WORKER_COLUMNS, agent_team_worker_from_row};
use crate::storage::{Storage, THREAD_COLUMNS, thread_from_row};

/// Depth of the channel between an adapter and its forwarding task.
const EVENT_CHANNEL_DEPTH: usize = 1024;
/// Depth of the per-turn worker operation channel.
const OP_CHANNEL_DEPTH: usize = 64;
/// Upper bound on waiting for a provider cancellation before the worker releases its slot.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// Counts produced by startup reconciliation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Turns moved from an active status to `interrupted`.
    pub turns_interrupted: usize,
    /// Pending approvals that were cancelled.
    pub approvals_cancelled: usize,
    /// Queued turns left untouched for the user to resume.
    pub queued_preserved: usize,
    /// Armed background tasks closed `cancelled` by this pass that still owe one notification.
    pub armed_closed_tasks: Vec<BackgroundTaskSummary>,
}

/// High-priority cancellation signal of one turn worker.
#[derive(Clone)]
pub(crate) struct CancelToken {
    sender: watch::Sender<bool>,
}

impl CancelToken {
    fn new() -> Self {
        let (sender, _) = watch::channel(false);
        Self { sender }
    }

    fn cancel(&self) {
        let _ = self.sender.send(true);
    }

    fn is_cancelled(&self) -> bool {
        *self.sender.borrow()
    }

    async fn cancelled(&self) {
        let mut rx = self.sender.subscribe();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

/// Payload that starts one provider turn inside its worker.
struct StartTurn {
    thread: Thread,
    turn: Turn,
    cwd: PathBuf,
    handoff: Option<HandoffPlan>,
    host_restart_continuation: bool,
}

/// Owned parameters of one dispatched turn worker.
pub(crate) struct WorkerLaunch {
    pub(crate) generation: u64,
    pub(crate) thread: Thread,
    pub(crate) turn: Turn,
    pub(crate) cwd: PathBuf,
    pub(crate) handoff: Option<HandoffPlan>,
    pub(crate) host_restart_continuation: bool,
    pub(crate) start_semaphore: Option<Arc<Semaphore>>,
}

/// Owned parameters that start one agent-team child provider turn.
pub struct AgentTeamWorkerLaunch {
    /// Persisted child run projection this worker executes.
    pub worker: AgentTeamWorkerSummary,
    /// Immutable host guardrails, role prompt and task packet delivered as session instructions.
    pub effective_prompt: String,
    /// Prompt carried as the provider user message, including a follow-up override when present.
    pub user_text: String,
    /// Checkout directory the provider process runs in.
    pub cwd: PathBuf,
    /// Workspace the child run belongs to.
    pub workspace_id: String,
    /// Project the parent thread belongs to.
    pub project_id: String,
    /// Attachments resolved to on-disk blobs for this worker turn.
    pub resolved_attachments: Vec<crate::ports::ResolvedAttachment>,
    /// Whether the resolved role of this run may delegate child runs.
    pub agent_team_can_delegate: bool,
    /// Host-enforced maximum delegation depth of the resolved role.
    pub agent_team_max_child_depth: u32,
}

/// Owned state of one agent-team child worker task.
struct AgentTeamWorkerContext {
    generation: u64,
    worker: AgentTeamWorkerSummary,
    worker_id: String,
    parent_thread_id: String,
    token: CancelToken,
    cleanup_started: Arc<AtomicBool>,
    slot_released: Arc<AtomicBool>,
    effective_prompt: String,
    user_text: String,
    cwd: PathBuf,
    workspace_id: String,
    project_id: String,
    resolved_attachments: Vec<crate::ports::ResolvedAttachment>,
    agent_team_can_delegate: bool,
    agent_team_max_child_depth: u32,
    adapter: Arc<dyn ProviderAdapter>,
}

/// Shared cancellation/lifecycle state carried through one worker task.
struct WorkerContext {
    generation: u64,
    turn_id: String,
    token: CancelToken,
    cleanup_started: Arc<AtomicBool>,
    start_semaphore: Option<Arc<Semaphore>>,
}

/// One ordered operation executed by a turn worker off the serial actor.
enum AdapterOp {
    Start(Box<StartTurn>),
    Steer(SteerInput),
    RespondApproval {
        request_id: String,
        kind: ApprovalKind,
        decision: ApprovalDecision,
    },
    RespondUserInput {
        request_id: String,
        kind: ApprovalKind,
        answers: UserInputAnswers,
    },
}

/// The per-turn worker handle that owns preemptive cancellation and its operation queue.
struct TurnWorkerHandle {
    generation: u64,
    cancel: CancelToken,
    cancel_cleanup_started: Arc<AtomicBool>,
    op_tx: mpsc::Sender<AdapterOp>,
    done: watch::Receiver<bool>,
}

/// A provider turn whose worker has registered its live adapter handle.
struct ActiveRun {
    worker: TurnWorkerHandle,
    handle: TurnHandle,
    adapter: Arc<dyn ProviderAdapter>,
    forwarder: Option<JoinHandle<()>>,
}

/// One slot per turn: a starting placeholder or an active supervised run.
enum RunSlot {
    Starting(TurnWorkerHandle),
    Active(ActiveRun),
}

impl RunSlot {
    fn worker(&self) -> &TurnWorkerHandle {
        match self {
            Self::Starting(worker) => worker,
            Self::Active(run) => &run.worker,
        }
    }
}

struct SupervisorState {
    slots: HashMap<String, RunSlot>,
    agent_team_slots: HashMap<String, RunSlot>,
    /// Parent thread of each supervised Agent Team child run, keyed by run id.
    agent_team_parent_threads: HashMap<String, String>,
    shutdown: bool,
}

/// One field of the structured question recorded on an approval request.
pub(crate) struct QuestionField {
    pub(crate) id: String,
    pub(crate) text: String,
    pub(crate) required: bool,
}

/// The ordered answers a decision submits for one structured question.
pub(crate) struct QuestionSubmission {
    pub(crate) fields: Vec<QuestionField>,
    /// The single-value projection, one entry per field in question order.
    pub(crate) answers: Vec<String>,
    /// Every selected value per field, in question order.
    pub(crate) groups: Vec<Vec<String>>,
}

/// Reads the fields of a recorded structured question.
///
/// An OpenCode v2 form carries `fields` keyed by `key`, while a provider-neutral payload carries
/// `questions` with an `id` and `text`. Absent, misshapen or non-array metadata yields no fields
/// instead of an error, so an unreadable payload can never panic the provider path.
pub(crate) fn question_fields(payload: &Value) -> Vec<QuestionField> {
    let Some(fields) = payload
        .get("questions")
        .or_else(|| payload.get("fields"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    fields
        .iter()
        .map(|field| QuestionField {
            id: field
                .get("id")
                .or_else(|| field.get("key"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            text: field
                .get("text")
                .or_else(|| field.get("label"))
                .or_else(|| field.get("title"))
                .or_else(|| field.get("question"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            required: field
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        })
        .collect()
}

/// The ordered answers a decision submits for a structured question.
///
/// `answers_grouped` is authoritative when the client sent it, then the flat `answers`, and the
/// legacy single `answer` becomes a one-element list otherwise. The flat list is always a
/// one-value-per-field projection so a host or history reader that only understands it still works.
/// An answered decision that leaves a required field blank, or selects nothing for it, yields
/// `None`, so the command path can keep the approval pending and the provider path can refuse to
/// resume with a partial answer.
pub(crate) fn question_submission(
    payload: &Value,
    decision: &ApprovalDecision,
) -> Option<QuestionSubmission> {
    let groups = decision.answers_grouped.clone().unwrap_or_else(|| {
        decision
            .answers
            .clone()
            .unwrap_or_else(|| vec![decision.answer.clone().unwrap_or_default()])
            .into_iter()
            .map(|answer| {
                if answer.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![answer]
                }
            })
            .collect()
    });
    let answers = groups
        .iter()
        .map(|group| group.first().cloned().unwrap_or_default())
        .collect::<Vec<_>>();
    let fields = question_fields(payload);
    if decision.outcome == ApprovalOutcome::Answered {
        let satisfied = if fields.is_empty() {
            groups
                .iter()
                .any(|group| group.iter().any(|answer| !answer.trim().is_empty()))
        } else {
            fields.iter().enumerate().all(|(index, field)| {
                !field.required
                    || groups
                        .get(index)
                        .is_some_and(|group| group.iter().any(|answer| !answer.trim().is_empty()))
            })
        };
        if !satisfied {
            return None;
        }
    }
    Some(QuestionSubmission {
        fields,
        answers,
        groups,
    })
}

/// Owns every running turn of this host.
pub struct ActiveRunSupervisor {
    storage: Storage,
    providers: Arc<dyn ProviderRegistry>,
    blobs: BlobStore,
    bus: Arc<EventBus>,
    router: Arc<ApprovalRouter>,
    sink: Arc<dyn RuntimeSink>,
    limits: HotBufferLimits,
    state: Arc<Mutex<SupervisorState>>,
    next_generation: AtomicU64,
    shutting_down: AtomicBool,
    /// Optional capacity limit for exclusive provider subprocesses; shared-server adapters skip it.
    process_slots: Mutex<Option<Arc<Semaphore>>>,
    /// Shared host CLI endpoint/credential populated once the listener is bound.
    cli_env: std::sync::RwLock<Option<Arc<std::sync::RwLock<Option<crate::runtime::HostCliEnv>>>>>,
    /// Proxy environment overlaid on every provider turn child.
    proxy_env: std::sync::RwLock<crate::proxy::ProxyEnv>,
}

impl ActiveRunSupervisor {
    /// Assemble a supervisor; it stays inert until a turn is dispatched.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        storage: Storage,
        providers: Arc<dyn ProviderRegistry>,
        blobs: BlobStore,
        bus: Arc<EventBus>,
        router: Arc<ApprovalRouter>,
        sink: Arc<dyn RuntimeSink>,
        limits: HotBufferLimits,
    ) -> Arc<Self> {
        Arc::new(Self {
            storage,
            providers,
            blobs,
            bus,
            router,
            sink,
            limits,
            state: Arc::new(Mutex::new(SupervisorState {
                slots: HashMap::new(),
                agent_team_slots: HashMap::new(),
                agent_team_parent_threads: HashMap::new(),
                shutdown: false,
            })),
            next_generation: AtomicU64::new(1),
            shutting_down: AtomicBool::new(false),
            process_slots: Mutex::new(None),
            cli_env: std::sync::RwLock::new(None),
            proxy_env: std::sync::RwLock::new(crate::proxy::ProxyEnv::default()),
        })
    }

    /// Bound how many exclusive provider subprocesses may run at once; `0` means unlimited.
    pub fn set_max_provider_processes(&self, max: usize) {
        let slots = (max > 0).then(|| Arc::new(Semaphore::new(max)));
        *lock(&self.process_slots) = slots;
    }

    /// Share the host CLI endpoint/credential handle used for each provider turn.
    pub fn set_cli_env(&self, handle: Arc<std::sync::RwLock<Option<crate::runtime::HostCliEnv>>>) {
        if let Ok(mut slot) = self.cli_env.write() {
            *slot = Some(handle);
        }
    }

    /// Share the proxy environment injected into every provider turn.
    pub fn set_proxy_env(&self, env: crate::proxy::ProxyEnv) {
        if let Ok(mut slot) = self.proxy_env.write() {
            *slot = env;
        }
    }

    /// Storage this supervisor persists through.
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Allocate a unique generation identifying one dispatch attempt of a turn.
    pub fn allocate_generation(&self) -> u64 {
        self.next_generation.fetch_add(1, Ordering::Relaxed)
    }

    /// Reserve a starting slot and spawn the turn worker without awaiting provider I/O.
    pub(crate) fn start_worker(self: &Arc<Self>, launch: WorkerLaunch) -> Result<(), CoreError> {
        let WorkerLaunch {
            generation,
            thread,
            turn,
            cwd,
            handoff,
            host_restart_continuation,
            start_semaphore,
        } = launch;
        let (op_tx, op_rx) = mpsc::channel(OP_CHANNEL_DEPTH);
        let (done_tx, done_rx) = watch::channel(false);
        let token = CancelToken::new();
        let cleanup = Arc::new(AtomicBool::new(false));
        let turn_id = turn.turn_id.clone();
        let worker = TurnWorkerHandle {
            generation,
            cancel: token.clone(),
            cancel_cleanup_started: cleanup.clone(),
            op_tx: op_tx.clone(),
            done: done_rx,
        };
        if op_tx
            .try_send(AdapterOp::Start(Box::new(StartTurn {
                thread,
                turn,
                cwd,
                handoff,
                host_restart_continuation,
            })))
            .is_err()
        {
            return Err(CoreError::InvalidState(
                "turn worker operation channel could not be seeded".to_owned(),
            ));
        }
        {
            let mut state = lock(&self.state);
            if state.shutdown || self.shutting_down.load(Ordering::SeqCst) {
                return Err(CoreError::InvalidState(
                    "runtime is shutting down".to_owned(),
                ));
            }
            state
                .slots
                .insert(turn_id.clone(), RunSlot::Starting(worker));
        }
        let supervisor = Arc::clone(self);
        let context = WorkerContext {
            generation,
            turn_id,
            token,
            cleanup_started: cleanup,
            start_semaphore,
        };
        tokio::spawn(async move {
            supervisor.run_worker(context, op_rx, done_tx).await;
        });
        Ok(())
    }

    /// Start the provider turn described by `turn` without blocking the caller.
    ///
    /// Kept as an async facade for existing callers; the provider handshake runs inside a
    /// preemptive worker task and its result reaches the actor through the sink.
    pub async fn dispatch(
        self: &Arc<Self>,
        thread: &Thread,
        turn: &Turn,
        cwd: PathBuf,
        host_restart_continuation: bool,
    ) -> Result<(), CoreError> {
        self.start_worker(WorkerLaunch {
            generation: self.allocate_generation(),
            thread: thread.clone(),
            turn: turn.clone(),
            cwd,
            handoff: None,
            host_restart_continuation,
            start_semaphore: None,
        })
    }

    /// Start one Agent Team child run without blocking the serial actor.
    ///
    /// The worker uses its own slot table so a leaf run never counts as a main thread turn, while
    /// sharing the host provider process semaphore and generation guard.
    pub async fn dispatch_agent_team(
        self: &Arc<Self>,
        launch: AgentTeamWorkerLaunch,
    ) -> Result<(), CoreError> {
        let AgentTeamWorkerLaunch {
            worker: worker_summary,
            effective_prompt,
            user_text,
            cwd,
            workspace_id,
            project_id,
            resolved_attachments,
            agent_team_can_delegate,
            agent_team_max_child_depth,
        } = launch;
        let worker_id = worker_summary.worker_id.clone();
        let parent_thread_id = worker_summary.parent_thread_id.clone();
        let Some(adapter) = self.providers.get(&worker_summary.provider) else {
            self.sink
                .agent_team_agent_event(
                    worker_id,
                    NormalizedAgentEvent::TurnFailed {
                        error_code: "provider_unavailable".to_owned(),
                        message: format!(
                            "no adapter registered for provider `{}`",
                            worker_summary.provider
                        ),
                    },
                )
                .await;
            return Ok(());
        };
        let generation = self.allocate_generation();
        let (op_tx, op_rx) = mpsc::channel(OP_CHANNEL_DEPTH);
        let (done_tx, done_rx) = watch::channel(false);
        let token = CancelToken::new();
        let cleanup_started = Arc::new(AtomicBool::new(false));
        let slot_released = Arc::new(AtomicBool::new(false));
        let worker = TurnWorkerHandle {
            generation,
            cancel: token.clone(),
            cancel_cleanup_started: cleanup_started.clone(),
            op_tx,
            done: done_rx,
        };
        {
            let mut state = lock(&self.state);
            if state.shutdown || self.shutting_down.load(Ordering::SeqCst) {
                return Err(CoreError::InvalidState(
                    "runtime is shutting down".to_owned(),
                ));
            }
            if state.agent_team_slots.contains_key(&worker_id) {
                return Err(CoreError::InvalidState(format!(
                    "Agent Team child run `{worker_id}` is already active"
                )));
            }
            state
                .agent_team_slots
                .insert(worker_id.clone(), RunSlot::Starting(worker));
            state
                .agent_team_parent_threads
                .insert(worker_id.clone(), parent_thread_id.clone());
        }
        let supervisor = Arc::clone(self);
        let context = AgentTeamWorkerContext {
            generation,
            worker: worker_summary,
            worker_id: worker_id.clone(),
            parent_thread_id,
            token,
            cleanup_started,
            slot_released,
            effective_prompt,
            user_text,
            cwd,
            workspace_id,
            project_id,
            resolved_attachments,
            agent_team_can_delegate,
            agent_team_max_child_depth,
            adapter,
        };
        tokio::spawn(async move {
            supervisor.run_agent_team_worker(context, op_rx).await;
            let _ = done_tx.send(true);
        });
        Ok(())
    }

    async fn run_agent_team_worker(
        self: Arc<Self>,
        context: AgentTeamWorkerContext,
        op_rx: mpsc::Receiver<AdapterOp>,
    ) {
        let worker_id = context.worker_id.clone();
        let generation = context.generation;
        let parent_thread_id = context.parent_thread_id.clone();
        self.drive_agent_team_worker(&context, op_rx).await;
        self.remove_agent_team_if(&worker_id, generation);
        if !context.slot_released.swap(true, Ordering::SeqCst) {
            self.sink
                .agent_team_slot_released(parent_thread_id, worker_id)
                .await;
        }
    }

    async fn drive_agent_team_worker(
        self: &Arc<Self>,
        context: &AgentTeamWorkerContext,
        mut op_rx: mpsc::Receiver<AdapterOp>,
    ) {
        let token = context.token.clone();
        let adapter = context.adapter.clone();
        let worker_id = context.worker_id.clone();
        let exclusive_process = !matches!(adapter.provider_id(), "opencode" | "claude_sdk");
        let process_slots = lock(&self.process_slots).clone();
        let _process_permit = match process_slots {
            Some(semaphore) if exclusive_process => {
                tokio::select! {
                    biased;
                    permit = semaphore.acquire_owned() => match permit {
                        Ok(permit) => Some(permit),
                        Err(_) => return,
                    },
                    _ = token.cancelled() => return,
                }
            }
            _ => None,
        };
        if !context.cwd.is_dir() {
            self.report_agent_team_failure(
                &worker_id,
                "workspace_missing",
                format!(
                    "workspace directory does not exist: {}",
                    context.cwd.display()
                ),
            )
            .await;
            return;
        }
        let cwd = match tokio::fs::canonicalize(&context.cwd).await {
            Ok(path) => path,
            Err(error) => {
                self.report_agent_team_failure(
                    &worker_id,
                    "workspace_invalid",
                    format!("workspace directory cannot be resolved: {error}"),
                )
                .await;
                return;
            }
        };
        let proxy_env = self
            .proxy_env
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let permission_mode = match context.worker.permission_policy {
            AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
                PermissionMode::Supervised
            }
            AgentTeamPermissionPolicy::IsolatedWrite => PermissionMode::AutoAcceptEdits,
            AgentTeamPermissionPolicy::AutoWrite => PermissionMode::Auto,
            AgentTeamPermissionPolicy::FullAccess => PermissionMode::FullAccess,
        };
        let agent_team_leaf = !context.agent_team_can_delegate
            || context.worker.depth >= context.agent_team_max_child_depth;
        let turn_context = TurnContext {
            thread_id: context.parent_thread_id.clone(),
            turn_id: worker_id.clone(),
            provider_session_id: context.worker.provider_session_id.clone(),
            user_message: UserMessage {
                text: context.user_text.clone(),
                attachments: Vec::new(),
            },
            model: context.worker.model.clone(),
            reasoning_effort: context.worker.reasoning_effort.clone(),
            permission_mode,
            interaction_mode: InteractionMode::Normal,
            cwd,
            env: build_agent_team_turn_env(
                &context.parent_thread_id,
                &context.workspace_id,
                &context.project_id,
                &proxy_env,
                agent_team_leaf,
            ),
            resolved_attachments: context.resolved_attachments.clone(),
            session_instructions: Some(context.effective_prompt.clone()),
            agent_team_leaf,
            agent_team_run_id: Some(worker_id.clone()),
            agent_team_depth: context.worker.depth,
            agent_team_can_delegate: context.agent_team_can_delegate,
            agent_team_max_child_depth: context.agent_team_max_child_depth,
            lightweight: false,
        };
        let synthetic_handle = TurnHandle {
            thread_id: context.parent_thread_id.clone(),
            turn_id: worker_id.clone(),
            provider_session_id: context.worker.provider_session_id.clone(),
        };
        let (events, mut received) = mpsc::channel(EVENT_CHANNEL_DEPTH);
        let start_result = tokio::select! {
            biased;
            result = adapter.start_turn(turn_context, events) => result,
            _ = token.cancelled() => {
                if !context.cleanup_started.swap(true, Ordering::SeqCst) {
                    cancel_adapter_with_timeout(
                        adapter.as_ref(),
                        &synthetic_handle,
                        &worker_id,
                        "preempted agent-team provider start",
                    )
                    .await;
                }
                return;
            }
        };
        let handle = match start_result {
            Ok(handle) => handle,
            Err(error) => {
                if !token.is_cancelled() {
                    self.report_agent_team_failure(&worker_id, "start_failed", error.to_string())
                        .await;
                }
                return;
            }
        };
        let stale = token.is_cancelled()
            || self.shutting_down.load(Ordering::SeqCst)
            || !self.agent_team_generation_current(&worker_id, context.generation);
        if stale {
            if !context.cleanup_started.swap(true, Ordering::SeqCst) {
                cancel_adapter_with_timeout(
                    adapter.as_ref(),
                    &handle,
                    &worker_id,
                    "stale agent-team provider start",
                )
                .await;
            }
            return;
        }
        let worker_op_tx = {
            let mut state = lock(&self.state);
            let valid = !self.shutting_down.load(Ordering::SeqCst)
                && matches!(
                    state.agent_team_slots.get(&worker_id),
                    Some(RunSlot::Starting(worker))
                        if worker.generation == context.generation
                            && !worker.cancel.is_cancelled()
                );
            if !valid {
                Err(())
            } else {
                match state.agent_team_slots.remove(&worker_id) {
                    Some(RunSlot::Starting(worker)) => {
                        let op_tx = worker.op_tx.clone();
                        state.agent_team_slots.insert(
                            worker_id.clone(),
                            RunSlot::Active(ActiveRun {
                                worker,
                                handle: handle.clone(),
                                adapter: adapter.clone(),
                                forwarder: None,
                            }),
                        );
                        Ok(op_tx)
                    }
                    _ => Err(()),
                }
            }
        };
        let worker_op_tx = match worker_op_tx {
            Ok(op_tx) => op_tx,
            Err(()) => {
                if !context.cleanup_started.swap(true, Ordering::SeqCst) {
                    cancel_adapter_with_timeout(
                        adapter.as_ref(),
                        &handle,
                        &worker_id,
                        "Agent Team run whose slot vanished",
                    )
                    .await;
                }
                return;
            }
        };
        let (forward_done_tx, mut forward_done_rx) = oneshot::channel::<()>();
        let supervisor = Arc::clone(self);
        let sink = self.sink.clone();
        let router = self.router.clone();
        let forward_run = worker_id.clone();
        let forward_parent = context.parent_thread_id.clone();
        let forward_released = context.slot_released.clone();
        let forward_generation = context.generation;
        let forward_sink = sink.clone();
        let forwarder = tokio::spawn(async move {
            let sink = forward_sink;
            let mut forward_done_tx = Some(forward_done_tx);
            let mut released = false;
            while let Some(event) = received.recv().await {
                if released {
                    break;
                }
                let approval_request = match &event {
                    NormalizedAgentEvent::ApprovalRequested {
                        request_id,
                        kind,
                        request,
                    } => Some((request_id.clone(), *kind, request.clone())),
                    NormalizedAgentEvent::ChildApprovalRequested {
                        request_id,
                        kind,
                        request,
                        ..
                    } => Some((request_id.clone(), *kind, request.clone())),
                    _ => None,
                };
                if let Some((request_id, kind, request)) = approval_request {
                    let decision = router.register(&request_id);
                    sink.agent_team_agent_event(forward_run.clone(), event)
                        .await;
                    let op_tx = worker_op_tx.clone();
                    tokio::spawn(async move {
                        let Ok(decision) = decision.await else {
                            return;
                        };
                        let op = match kind {
                            ApprovalKind::UserInputQuestion => {
                                let Some(submission) =
                                    question_submission(&request.payload, &decision)
                                else {
                                    tracing::warn!(
                                        %request_id,
                                        "structured question kept pending: the decision leaves a required answer blank"
                                    );
                                    return;
                                };
                                AdapterOp::RespondUserInput {
                                    request_id,
                                    kind,
                                    answers: UserInputAnswers {
                                        answers: submission.answers,
                                        groups: submission.groups,
                                    },
                                }
                            }
                            _ => AdapterOp::RespondApproval {
                                request_id,
                                kind,
                                decision,
                            },
                        };
                        if op_tx.send(op).await.is_err() {
                            tracing::debug!(
                                "agent-team approval answer could not reach a worker that already ended"
                            );
                        }
                    });
                    continue;
                }
                let terminal = matches!(
                    event,
                    NormalizedAgentEvent::TurnCompleted { .. }
                        | NormalizedAgentEvent::TurnFailed { .. }
                        | NormalizedAgentEvent::AuthRequired { .. }
                );
                sink.agent_team_agent_event(forward_run.clone(), event)
                    .await;
                if terminal {
                    released = true;
                    supervisor.remove_agent_team_if(&forward_run, forward_generation);
                    if !forward_released.swap(true, Ordering::SeqCst) {
                        sink.agent_team_slot_released(forward_parent.clone(), forward_run.clone())
                            .await;
                    }
                    if let Some(done) = forward_done_tx.take() {
                        let _ = done.send(());
                    }
                    break;
                }
            }
            if !released {
                supervisor.remove_agent_team_if(&forward_run, forward_generation);
                if !forward_released.swap(true, Ordering::SeqCst) {
                    sink.agent_team_slot_released(forward_parent, forward_run)
                        .await;
                }
                if let Some(done) = forward_done_tx.take() {
                    let _ = done.send(());
                }
            }
        });
        let forwarder_abort = forwarder.abort_handle();
        {
            let mut state = lock(&self.state);
            let stored = match state.agent_team_slots.get_mut(&worker_id) {
                Some(RunSlot::Active(run)) if run.worker.generation == context.generation => {
                    run.forwarder = Some(forwarder);
                    true
                }
                _ => false,
            };
            if !stored {
                drop(state);
                forwarder_abort.abort();
                return;
            }
        }
        let mut ops = JoinSet::new();
        let mut cancelled_loop = false;
        loop {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    if !context.cleanup_started.swap(true, Ordering::SeqCst) {
                        cancel_adapter_with_timeout(
                            adapter.as_ref(),
                            &handle,
                            &worker_id,
                            "supervised agent-team turn",
                        )
                        .await;
                    }
                    cancelled_loop = true;
                    break;
                }
                _ = &mut forward_done_rx => break,
                op = op_rx.recv() => match op {
                    Some(AdapterOp::Steer(input)) => {
                        let op_adapter = adapter.clone();
                        let op_handle = handle.clone();
                        let op_token = token.clone();
                        ops.spawn(async move {
                            run_steer_op(op_adapter, op_handle, input, op_token).await;
                        });
                    }
                    Some(op @ (AdapterOp::RespondApproval { .. } | AdapterOp::RespondUserInput { .. })) => {
                        let op_adapter = adapter.clone();
                        let op_handle = handle.clone();
                        let op_token = token.clone();
                        let failure_sink = sink.clone();
                        let failure_run = worker_id.clone();
                        ops.spawn(async move {
                            run_agent_team_approval_op(
                                op_adapter,
                                op_handle,
                                op,
                                op_token,
                                failure_sink,
                                failure_run,
                            )
                            .await;
                        });
                    }
                    Some(AdapterOp::Start(_)) => {}
                    None => break,
                },
                Some(_) = ops.join_next(), if !ops.is_empty() => {}
            }
        }
        ops.abort_all();
        if cancelled_loop {
            forwarder_abort.abort();
        }
    }

    async fn report_agent_team_failure(&self, worker_id: &str, error_code: &str, message: String) {
        self.sink
            .agent_team_agent_event(
                worker_id.to_owned(),
                NormalizedAgentEvent::TurnFailed {
                    error_code: error_code.to_owned(),
                    message,
                },
            )
            .await;
    }

    fn agent_team_generation_current(&self, worker_id: &str, generation: u64) -> bool {
        lock(&self.state)
            .agent_team_slots
            .get(worker_id)
            .is_some_and(|slot| {
                slot.worker().generation == generation && !slot.worker().cancel.is_cancelled()
            })
    }

    fn remove_agent_team_if(&self, worker_id: &str, generation: u64) {
        let mut state = lock(&self.state);
        let matches = match state.agent_team_slots.get(worker_id) {
            Some(RunSlot::Starting(worker)) => worker.generation == generation,
            Some(RunSlot::Active(run)) => run.worker.generation == generation,
            None => false,
        };
        if matches {
            state.agent_team_slots.remove(worker_id);
            state.agent_team_parent_threads.remove(worker_id);
        }
    }

    /// Inject a steering message into one running Agent Team child run.
    pub fn steer_agent_team(&self, worker_id: &str, text: &str) {
        let op_tx = lock(&self.state)
            .agent_team_slots
            .get(worker_id)
            .map(|slot| slot.worker().op_tx.clone());
        let Some(op_tx) = op_tx else {
            tracing::warn!(%worker_id, "steering an Agent Team run failed: run is not active");
            return;
        };
        let input = SteerInput {
            text: text.to_owned(),
            ..SteerInput::default()
        };
        match op_tx.try_send(AdapterOp::Steer(input)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(operation)) => {
                tokio::spawn(async move {
                    if op_tx.send(operation).await.is_err() {
                        tracing::warn!(
                            "steering an Agent Team run failed: worker ended before the operation"
                        );
                    }
                });
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::warn!(%worker_id, "steering an Agent Team run failed: worker ended");
            }
        }
    }

    /// Cancel one running Agent Team child run.
    pub fn cancel_agent_team(&self, worker_id: &str) {
        let token = lock(&self.state)
            .agent_team_slots
            .get(worker_id)
            .map(|slot| slot.worker().cancel.clone());
        if let Some(token) = token {
            token.cancel();
        }
    }

    /// Resolve one approval request raised by a running Agent Team child run.
    pub fn respond_agent_team_approval(
        &self,
        worker_id: &str,
        request_id: &str,
        decision: ApprovalDecision,
    ) {
        let active = lock(&self.state).agent_team_slots.contains_key(worker_id);
        if !active {
            tracing::debug!(
                %worker_id,
                %request_id,
                "agent_team approval response target is no longer active; resolving any late waiter"
            );
        }
        if !self.router.resolve(request_id, decision) {
            tracing::debug!(
                %worker_id,
                %request_id,
                "agent-team approval no longer had a waiting worker"
            );
        }
    }

    /// Cancel every supervised Agent Team child run of one parent thread.
    pub fn cancel_all_agent_team_for_thread(&self, thread_id: &str) {
        let tokens = {
            let state = lock(&self.state);
            state
                .agent_team_slots
                .keys()
                .filter(|worker_id| {
                    state
                        .agent_team_parent_threads
                        .get(*worker_id)
                        .is_some_and(|parent| parent == thread_id)
                })
                .filter_map(|worker_id| state.agent_team_slots.get(worker_id))
                .map(|slot| slot.worker().cancel.clone())
                .collect::<Vec<_>>()
        };
        for token in tokens {
            token.cancel();
        }
    }

    /// Whether any Agent Team child run of one parent thread still holds a slot.
    pub fn has_active_agent_team_for_thread(&self, thread_id: &str) -> bool {
        let state = lock(&self.state);
        state
            .agent_team_parent_threads
            .values()
            .any(|parent| parent == thread_id)
    }

    /// Drive one turn worker from its queued `Start` operation to cleanup.
    async fn run_worker(
        self: Arc<Self>,
        context: WorkerContext,
        mut op_rx: mpsc::Receiver<AdapterOp>,
        done_tx: watch::Sender<bool>,
    ) {
        let Some(AdapterOp::Start(start)) = op_rx.recv().await else {
            self.remove_starting_if(&context.turn_id, context.generation);
            let _ = done_tx.send(true);
            return;
        };
        self.drive_worker(context, *start, op_rx).await;
        let _ = done_tx.send(true);
    }

    async fn drive_worker(
        self: Arc<Self>,
        context: WorkerContext,
        start: StartTurn,
        mut op_rx: mpsc::Receiver<AdapterOp>,
    ) {
        let WorkerContext {
            generation,
            turn_id,
            token,
            cleanup_started,
            start_semaphore,
        } = context;
        // Resume concurrency is bounded around provider handshakes; a cancelled wait releases at once.
        let _permit = if let Some(semaphore) = start_semaphore {
            tokio::select! {
                biased;
                permit = semaphore.acquire_owned() => match permit {
                    Ok(permit) => Some(permit),
                    Err(_) => {
                        self.remove_starting_if(&turn_id, generation);
                        return;
                    }
                },
                _ = token.cancelled() => {
                    self.remove_starting_if(&turn_id, generation);
                    return;
                }
            }
        } else {
            None
        };

        let StartTurn {
            thread,
            turn,
            cwd,
            handoff: handoff_plan,
            host_restart_continuation: _host_restart_continuation,
        } = start;
        let thread_id = thread.thread_id.clone();
        if !cwd.is_dir() {
            self.report_failure(
                &turn_id,
                "workspace_missing",
                format!("workspace directory does not exist: {}", cwd.display()),
            )
            .await;
            self.remove_starting_if(&turn_id, generation);
            return;
        }
        // The provider must run inside the exact checkout recorded for the thread: resolve both
        // sides so a relative path, a symlink swap or a stale workspace row can never widen or
        // redirect the working directory.
        let canonical_cwd = match tokio::fs::canonicalize(&cwd).await {
            Ok(path) => path,
            Err(error) => {
                self.report_failure(
                    &turn_id,
                    "workspace_invalid",
                    format!("workspace directory cannot be resolved: {error}"),
                )
                .await;
                self.remove_starting_if(&turn_id, generation);
                return;
            }
        };
        let recorded_root = self
            .storage
            .thread_workspace_root(&thread_id)
            .await
            .ok()
            .flatten();
        let Some(recorded_root) = recorded_root else {
            self.report_failure(
                &turn_id,
                "workspace_invalid",
                "thread workspace has no checkout path".to_owned(),
            )
            .await;
            self.remove_starting_if(&turn_id, generation);
            return;
        };
        let canonical_root = std::fs::canonicalize(&recorded_root).unwrap_or(recorded_root);
        if canonical_cwd != canonical_root {
            self.report_failure(
                &turn_id,
                "workspace_invalid",
                format!(
                    "workspace directory does not match the thread checkout: {}",
                    cwd.display()
                ),
            )
            .await;
            self.remove_starting_if(&turn_id, generation);
            return;
        }
        let cwd = canonical_cwd;
        let Some(adapter) = self.providers.get(&turn.provider) else {
            self.report_failure(
                &turn_id,
                "provider_not_found",
                format!("no adapter registered for provider `{}`", turn.provider),
            )
            .await;
            self.remove_starting_if(&turn_id, generation);
            return;
        };

        // Only adapters that own one OS process per turn consume a capacity slot. OpenCode and the
        // Claude SDK bridge share one long-lived server, so charging them here would throttle
        // sibling turns that reuse an existing process. A cancelled wait releases immediately.
        let exclusive_process = !matches!(adapter.provider_id(), "opencode" | "claude_sdk");
        let process_slots = lock(&self.process_slots).clone();
        let _process_permit = match process_slots {
            Some(semaphore) if exclusive_process => {
                tokio::select! {
                    biased;
                    permit = semaphore.acquire_owned() => match permit {
                        Ok(permit) => Some(permit),
                        Err(_) => {
                            self.remove_starting_if(&turn_id, generation);
                            return;
                        }
                    },
                    _ = token.cancelled() => {
                        self.remove_starting_if(&turn_id, generation);
                        return;
                    }
                }
            }
            _ => None,
        };

        let mut dispatch_turn = turn.clone();
        let mut settled_handoff: Option<SettledHandoff> = None;
        if let Some(plan) = handoff_plan.as_ref() {
            let generated = tokio::select! {
                biased;
                generated = handoff::generate_handoff(
                    Some(adapter.as_ref()),
                    &plan.previous_provider,
                    &plan.next_provider,
                    &plan.completed_turns,
                    plan.timeout,
                ) => generated,
                _ = token.cancelled() => {
                    self.remove_starting_if(&turn_id, generation);
                    return;
                }
            };
            let (summary, source) = generated;
            dispatch_turn.user_message.text =
                format!("{summary}\n\n{}", dispatch_turn.user_message.text);
            settled_handoff = Some(SettledHandoff {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
                generation,
                previous_provider: plan.previous_provider.clone(),
                next_provider: plan.next_provider.clone(),
                summary,
                source,
            });
        }

        let resolved_attachments = match self
            .storage
            .resolve_attachments(&thread.thread_id, &dispatch_turn.user_message.attachments)
            .await
        {
            Ok(resolved) => resolved,
            Err(error) => {
                self.report_failure(&turn_id, "attachment_unavailable", error.to_string())
                    .await;
                self.remove_starting_if(&turn_id, generation);
                return;
            }
        };

        // Every turn carries the instruction; each adapter decides whether its native channel needs
        // it on a fresh session (persisted channels) or on every turn (per-process system prompts).
        // Orchestrator-mode main sessions append the Team Leader contract to the standard one.
        let session_instructions = Some(match thread.team_mode {
            ThreadTeamMode::Orchestrator => {
                format!("{TURN_INSTRUCTIONS}\n\n{ORCHESTRATOR_LEADER_INSTRUCTIONS}")
            }
            ThreadTeamMode::Standard | ThreadTeamMode::Unknown => TURN_INSTRUCTIONS.to_owned(),
        });
        let synthetic_handle = TurnHandle {
            thread_id: thread.thread_id.clone(),
            turn_id: turn_id.clone(),
            provider_session_id: thread.provider_session_id.clone(),
        };
        let cli_env = self
            .cli_env
            .read()
            .ok()
            .and_then(|guard| guard.clone())
            .and_then(|handle| handle.read().ok().and_then(|slot| slot.clone()));
        let proxy_env = self
            .proxy_env
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let context = TurnContext {
            thread_id: thread.thread_id.clone(),
            turn_id: turn_id.clone(),
            provider_session_id: thread.provider_session_id.clone(),
            user_message: dispatch_turn.user_message.clone(),
            model: dispatch_turn.model.clone(),
            reasoning_effort: dispatch_turn.reasoning_effort.clone(),
            // An Orchestrator main session only coordinates the workflow: it never writes business
            // files itself, so every permission mode is clamped to read-only orchestration
            // (`Supervised`) on the main turn. The stored thread permission mode stays untouched,
            // so worker spawns still inherit the operator's chosen session permission.
            permission_mode: match thread.team_mode {
                ThreadTeamMode::Orchestrator => PermissionMode::Supervised,
                ThreadTeamMode::Standard | ThreadTeamMode::Unknown => thread.permission_mode,
            },
            interaction_mode: thread.interaction_mode,
            cwd,
            env: build_turn_env(
                &thread.thread_id,
                &thread.workspace_id,
                &thread.project_id,
                cli_env.as_ref(),
                &proxy_env,
            ),
            resolved_attachments,
            session_instructions,
            agent_team_leaf: false,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
            lightweight: false,
        };
        // Only a provider background wake attaches the provider's already-started execution at
        // position zero through `attach_wake`. Host-directed wakes (`DirectedWake`) are ordinary
        // turns and always start through `start_turn`.
        let wake_key = if dispatch_turn.origin == Some(TurnOrigin::BackgroundWake) {
            match self.storage.turn_wake_key(&turn_id).await {
                Ok(Some(key)) => Some(key),
                Ok(None) => {
                    self.report_failure(
                        &turn_id,
                        "wake_missing",
                        "background wake turn has no provider wake key".to_owned(),
                    )
                    .await;
                    self.remove_starting_if(&turn_id, generation);
                    return;
                }
                Err(error) => {
                    self.report_failure(&turn_id, "wake_missing", error.to_string())
                        .await;
                    self.remove_starting_if(&turn_id, generation);
                    return;
                }
            }
        } else {
            None
        };
        let (events, mut received) = mpsc::channel(EVENT_CHANNEL_DEPTH);
        // Poll the provider start first when both it and a preexisting cancel are ready, so a fast
        // adapter that synchronously returns a handle still gets its session closed on shutdown; a
        // pending slow start is preempted immediately by the cancel branch.
        let start_result = tokio::select! {
            biased;
            result = async {
                match wake_key.as_deref() {
                    Some(key) => adapter.attach_wake(key, context, events).await,
                    None => adapter.start_turn(context, events).await,
                }
            } => result,
            _ = token.cancelled() => {
                if !cleanup_started.swap(true, Ordering::SeqCst) {
                    cancel_adapter_with_timeout(
                        adapter.as_ref(),
                        &synthetic_handle,
                        &turn_id,
                        "preempted provider start",
                    )
                    .await;
                }
                self.remove_starting_if(&turn_id, generation);
                self.sink.turn_slot_released(thread_id.clone()).await;
                return;
            }
        };
        let handle = match start_result {
            Ok(handle) => handle,
            Err(error) => {
                if !token.is_cancelled() {
                    self.report_failure(&turn_id, "start_failed", error.to_string())
                        .await;
                }
                self.remove_starting_if(&turn_id, generation);
                return;
            }
        };

        let persisted = self.persisted_turn_status(&turn_id).await.unwrap_or(None);
        let persisted_terminal = persisted.is_none_or(is_terminal_status);
        let stale = !self.generation_current(&turn_id, generation) || token.is_cancelled();
        let shutting_down = self.shutting_down.load(Ordering::SeqCst);
        if persisted_terminal || stale || shutting_down {
            if !cleanup_started.swap(true, Ordering::SeqCst) {
                cancel_adapter_with_timeout(
                    adapter.as_ref(),
                    &handle,
                    &turn_id,
                    "stale late provider start",
                )
                .await;
            }
            if shutting_down && let Some(session_id) = handle.provider_session_id.as_deref() {
                let _ = adapter.close_session(session_id).await;
            }
            self.remove_starting_if(&turn_id, generation);
            self.sink.turn_slot_released(thread_id.clone()).await;
            return;
        }

        let mut hot_buffer = ActiveTurnBuffer::new(
            thread.thread_id.clone(),
            turn_id.clone(),
            thread.last_event_seq,
            self.blobs.clone(),
            self.limits,
        );
        hot_buffer.seed_from_turn(&turn);
        let buffer = Arc::new(AsyncMutex::new(hot_buffer));
        let slot_outcome = {
            let mut state = lock(&self.state);
            let valid = !self.shutting_down.load(Ordering::SeqCst)
                && matches!(
                    state.slots.get(&turn_id),
                    Some(RunSlot::Starting(worker))
                        if worker.generation == generation && !worker.cancel.is_cancelled()
                );
            if !valid {
                Err(())
            } else {
                match state.slots.remove(&turn_id) {
                    Some(RunSlot::Starting(worker)) => {
                        self.bus.register_buffer(buffer.clone());
                        let op_tx = worker.op_tx.clone();
                        state.slots.insert(
                            turn_id.clone(),
                            RunSlot::Active(ActiveRun {
                                worker,
                                handle: handle.clone(),
                                adapter: adapter.clone(),
                                forwarder: None,
                            }),
                        );
                        Ok(op_tx)
                    }
                    _ => Err(()),
                }
            }
        };
        let worker = match slot_outcome {
            Ok(worker) => worker,
            Err(()) => {
                if !cleanup_started.swap(true, Ordering::SeqCst) {
                    cancel_adapter_with_timeout(
                        adapter.as_ref(),
                        &handle,
                        &turn_id,
                        "turn whose slot vanished",
                    )
                    .await;
                }
                if self.shutting_down.load(Ordering::SeqCst)
                    && let Some(session_id) = handle.provider_session_id.as_deref()
                {
                    let _ = adapter.close_session(session_id).await;
                }
                self.remove_starting_if(&turn_id, generation);
                self.sink.turn_slot_released(thread_id.clone()).await;
                return;
            }
        };

        if let Some(handoff) = settled_handoff {
            let accepted = self.sink.settle_handoff(handoff).await;
            if !accepted {
                if !cleanup_started.swap(true, Ordering::SeqCst) {
                    cancel_adapter_with_timeout(
                        adapter.as_ref(),
                        &handle,
                        &turn_id,
                        "turn whose handoff was rejected",
                    )
                    .await;
                }
                if self.shutting_down.load(Ordering::SeqCst)
                    && let Some(session_id) = handle.provider_session_id.as_deref()
                {
                    let _ = adapter.close_session(session_id).await;
                }
                self.remove_active_if(&turn_id, generation);
                if let Some(current) = self.bus.buffer_for(&thread_id)
                    && Arc::ptr_eq(&current, &buffer)
                {
                    self.bus.remove_buffer(&thread_id);
                }
                self.sink.turn_slot_released(thread_id.clone()).await;
                return;
            }
            if token.is_cancelled()
                || self.shutting_down.load(Ordering::SeqCst)
                || !self.active_generation_matches(&turn_id, generation)
            {
                let context = WorkerContext {
                    generation,
                    turn_id: turn_id.clone(),
                    token: token.clone(),
                    cleanup_started: cleanup_started.clone(),
                    start_semaphore: None,
                };
                self.worker_exit_cleanup(&context, &thread_id, &adapter, &handle)
                    .await;
                return;
            }
        }

        let (forward_done_tx, mut forward_done_rx) = oneshot::channel::<()>();
        let supervisor = Arc::clone(&self);
        let forward_turn = turn_id.clone();
        let forward_thread = thread_id.clone();
        let router = self.router.clone();
        let bus = self.bus.clone();
        let sink = self.sink.clone();
        let sink_forward = self.sink.clone();
        let buffer_for_task = buffer.clone();
        let forward_adapter = adapter.clone();
        let forward_handle = handle.clone();
        let forward_token = token.clone();
        let forwarder = tokio::spawn(async move {
            let mut forward_done_tx = Some(forward_done_tx);
            let mut released = false;
            let mut wait_deadline: Option<WaitDeadlineGuard> = None;
            while let Some(event) = received.recv().await {
                if released {
                    wait_deadline = None;
                    // After the terminal event only late background job updates and provider wake
                    // requests are still meaningful; the owning turn has already handed its slot
                    // back so a queued turn can start while the adapter's detached watcher stays
                    // alive.
                    if matches!(
                        event,
                        NormalizedAgentEvent::BackgroundJobUpdated { .. }
                            | NormalizedAgentEvent::BackgroundJobStreamClosed { .. }
                            | NormalizedAgentEvent::WakeRequested { .. }
                    ) {
                        sink_forward.agent_event(forward_turn.clone(), event).await;
                    }
                    continue;
                }
                let approval_request = match &event {
                    NormalizedAgentEvent::ApprovalRequested {
                        request_id,
                        kind,
                        request,
                    } => Some((request_id.clone(), *kind, request.clone())),
                    NormalizedAgentEvent::ChildApprovalRequested {
                        request_id,
                        kind,
                        request,
                        ..
                    } => Some((request_id.clone(), *kind, request.clone())),
                    _ => None,
                };
                if let Some((request_id, kind, request)) = approval_request {
                    // Register before forwarding so a decision that arrives while the sink is still
                    // persisting the request is queued instead of lost.
                    let decision = router.register(&request_id);
                    sink_forward.agent_event(forward_turn.clone(), event).await;
                    let op_tx = worker.clone();
                    tokio::spawn(async move {
                        let Ok(decision) = decision.await else {
                            return;
                        };
                        let op = match kind {
                            ApprovalKind::UserInputQuestion => {
                                let Some(submission) =
                                    question_submission(&request.payload, &decision)
                                else {
                                    tracing::warn!(
                                        %request_id,
                                        "structured question kept pending: the decision leaves \
                                         a required answer blank"
                                    );
                                    return;
                                };
                                AdapterOp::RespondUserInput {
                                    request_id,
                                    kind,
                                    answers: UserInputAnswers {
                                        answers: submission.answers,
                                        groups: submission.groups,
                                    },
                                }
                            }
                            _ => AdapterOp::RespondApproval {
                                request_id,
                                kind,
                                decision,
                            },
                        };
                        if op_tx.send(op).await.is_err() {
                            tracing::debug!(
                                "approval answer could not reach a turn worker that already ended"
                            );
                        }
                    });
                    continue;
                }

                // Track the live wait deadline so a host-side backstop still fails a turn whose
                // adapter watchdog never fires; stale timers are dropped on any end or terminal
                // frame and whenever this forwarder stops.
                match &event {
                    NormalizedAgentEvent::WaitStarted {
                        wait_id,
                        deadline_at,
                        ..
                    } => {
                        wait_deadline = Some(arm_wait_deadline(
                            forward_turn.clone(),
                            bounded_wait_id(wait_id),
                            *deadline_at,
                            sink_forward.clone(),
                            forward_token.clone(),
                        ));
                    }
                    NormalizedAgentEvent::WaitUpdated {
                        wait_id,
                        deadline_at,
                        ..
                    } => {
                        let bounded = bounded_wait_id(wait_id);
                        if wait_deadline
                            .as_ref()
                            .is_some_and(|guard| guard.wait_id == bounded)
                        {
                            wait_deadline = Some(arm_wait_deadline(
                                forward_turn.clone(),
                                bounded,
                                *deadline_at,
                                sink_forward.clone(),
                                forward_token.clone(),
                            ));
                        }
                    }
                    NormalizedAgentEvent::WaitEnded { wait_id, .. } => {
                        if wait_deadline
                            .as_ref()
                            .is_some_and(|guard| guard.wait_id == bounded_wait_id(wait_id))
                        {
                            wait_deadline = None;
                        }
                    }
                    NormalizedAgentEvent::TurnCompleted { .. }
                    | NormalizedAgentEvent::TurnFailed { .. }
                    | NormalizedAgentEvent::AuthRequired { .. } => {
                        wait_deadline = None;
                    }
                    _ => {}
                }

                let terminal = matches!(
                    event,
                    NormalizedAgentEvent::TurnCompleted { .. }
                        | NormalizedAgentEvent::TurnFailed { .. }
                        | NormalizedAgentEvent::AuthRequired { .. }
                );
                sink_forward.agent_event(forward_turn.clone(), event).await;
                if terminal {
                    // A natural completion leaves the buffer to the actor's terminal seal; the
                    // slot and worker are released now while the receiver keeps draining late
                    // background job updates until the adapter drops its sender.
                    released = true;
                    supervisor.remove_active_if(&forward_turn, generation);
                    if let Some(done) = forward_done_tx.take() {
                        let _ = done.send(());
                    }
                }
            }
            if !released {
                if let Some(current) = bus.buffer_for(&forward_thread)
                    && Arc::ptr_eq(&current, &buffer_for_task)
                {
                    bus.remove_buffer(&forward_thread);
                }
                supervisor.remove_active_if(&forward_turn, generation);
                if let Some(done) = forward_done_tx.take() {
                    let _ = done.send(());
                }
            }
        });
        let forwarder_abort = forwarder.abort_handle();
        {
            let mut state = lock(&self.state);
            let stored = match state.slots.get_mut(&turn_id) {
                Some(RunSlot::Active(run)) if run.worker.generation == generation => {
                    run.forwarder = Some(forwarder);
                    true
                }
                _ => false,
            };
            if !stored {
                drop(state);
                forwarder_abort.abort();
                if let Some(current) = self.bus.buffer_for(&thread_id)
                    && Arc::ptr_eq(&current, &buffer)
                {
                    self.bus.remove_buffer(&thread_id);
                }
                self.remove_active_if(&turn_id, generation);
                return;
            }
        }

        let mut ops = JoinSet::new();
        let mut cancelled_loop = false;
        loop {
            tokio::select! {
                biased;
                _ = token.cancelled() => {
                    if !cleanup_started.swap(true, Ordering::SeqCst) {
                        cancel_adapter_with_timeout(
                            forward_adapter.as_ref(),
                            &forward_handle,
                            &turn_id,
                            "supervised turn",
                        )
                        .await;
                    }
                    cancelled_loop = true;
                    break;
                }
                _ = &mut forward_done_rx => break,
                op = op_rx.recv() => match op {
                    Some(AdapterOp::Steer(input)) => {
                        let op_adapter = forward_adapter.clone();
                        let op_handle = forward_handle.clone();
                        let op_token = token.clone();
                        ops.spawn(async move {
                            run_steer_op(op_adapter, op_handle, input, op_token).await;
                        });
                    }
                    Some(op @ (AdapterOp::RespondApproval { .. } | AdapterOp::RespondUserInput { .. })) => {
                        let op_adapter = forward_adapter.clone();
                        let op_handle = forward_handle.clone();
                        let op_token = token.clone();
                        let failure_sink = sink.clone();
                        let failure_turn = turn_id.clone();
                        ops.spawn(async move {
                            run_approval_op(
                                op_adapter,
                                op_handle,
                                op,
                                op_token,
                                failure_sink,
                                failure_turn,
                            )
                            .await;
                        });
                    }
                    Some(AdapterOp::Start(_)) => {}
                    None => break,
                },
                Some(_) = ops.join_next(), if !ops.is_empty() => {}
            }
        }
        ops.abort_all();
        if cancelled_loop {
            // A cancellation that completes (or times out) releases the slot even when the
            // provider stream stays open; the forwarder would otherwise keep the turn supervised
            // forever. A natural completion leaves the buffer to the actor's terminal seal.
            forwarder_abort.abort();
            if let Some(current) = self.bus.buffer_for(&thread_id)
                && Arc::ptr_eq(&current, &buffer)
            {
                self.bus.remove_buffer(&thread_id);
            }
        }
        self.remove_active_if(&turn_id, generation);
        self.sink.turn_slot_released(thread_id).await;
    }

    async fn worker_exit_cleanup(
        &self,
        context: &WorkerContext,
        thread_id: &str,
        adapter: &Arc<dyn ProviderAdapter>,
        handle: &TurnHandle,
    ) {
        if !context.cleanup_started.swap(true, Ordering::SeqCst) {
            cancel_adapter_with_timeout(
                adapter.as_ref(),
                handle,
                &context.turn_id,
                "turn at worker exit",
            )
            .await;
        }
        if self.shutting_down.load(Ordering::SeqCst)
            && let Some(session_id) = handle.provider_session_id.as_deref()
        {
            let _ = adapter.close_session(session_id).await;
        }
        self.remove_active_if(&context.turn_id, context.generation);
        if let Some(current) = self.bus.buffer_for(thread_id)
            && current.try_lock().is_ok()
            && self
                .bus
                .hot_snapshot(thread_id)
                .is_some_and(|snapshot| snapshot.turn_id == context.turn_id)
        {
            self.bus.remove_buffer(thread_id);
        }
        self.sink.turn_slot_released(thread_id.to_owned()).await;
    }

    fn remove_starting_if(&self, turn_id: &str, generation: u64) {
        let mut state = lock(&self.state);
        if matches!(
            state.slots.get(turn_id),
            Some(RunSlot::Starting(worker)) if worker.generation == generation
        ) {
            state.slots.remove(turn_id);
        }
    }

    fn remove_active_if(&self, turn_id: &str, generation: u64) {
        let mut state = lock(&self.state);
        if matches!(
            state.slots.get(turn_id),
            Some(RunSlot::Active(run)) if run.worker.generation == generation
        ) {
            state.slots.remove(turn_id);
        }
    }

    fn generation_current(&self, turn_id: &str, generation: u64) -> bool {
        lock(&self.state).slots.get(turn_id).is_some_and(|slot| {
            slot.worker().generation == generation && !slot.worker().cancel.is_cancelled()
        })
    }

    fn active_generation_matches(&self, turn_id: &str, generation: u64) -> bool {
        lock(&self.state).slots.get(turn_id).is_some_and(
            |slot| matches!(slot, RunSlot::Active(run) if run.worker.generation == generation),
        )
    }

    async fn persisted_turn_status(&self, turn_id: &str) -> Result<Option<TurnStatus>, CoreError> {
        let row = sqlx::query("SELECT status FROM proj_turns WHERE turn_id = ?")
            .bind(turn_id)
            .fetch_optional(self.storage.read_pool())
            .await?;
        row.map(|row| {
            row.try_get::<String, _>("status")
                .map(|raw| parse_turn_status(&raw))
        })
        .transpose()
        .map_err(CoreError::from)
    }

    /// Signal cancellation of a turn synchronously; never queued behind provider I/O.
    pub fn request_cancel(&self, turn_id: &str) {
        let token = lock(&self.state)
            .slots
            .get(turn_id)
            .map(|slot| slot.worker().cancel.clone());
        if let Some(token) = token {
            token.cancel();
        }
    }

    /// Enqueue a steer operation for a turn worker without blocking the caller.
    pub fn request_steer(&self, turn_id: &str, input: SteerInput) {
        let op_tx = lock(&self.state)
            .slots
            .get(turn_id)
            .map(|slot| slot.worker().op_tx.clone());
        let Some(op_tx) = op_tx else {
            tracing::warn!(%turn_id, "steering a turn failed: turn is not active");
            return;
        };
        match op_tx.try_send(AdapterOp::Steer(input)) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(op)) => {
                tokio::spawn(async move {
                    if op_tx.send(op).await.is_err() {
                        tracing::warn!("steering a turn failed: worker ended before the operation");
                    }
                });
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::warn!(%turn_id, "steering a turn failed: worker ended");
            }
        }
    }

    /// Inject a message into a running turn.
    pub async fn steer(&self, turn_id: &str, input: SteerInput) -> Result<SteerAck, CoreError> {
        let (handle, adapter) = self
            .run(turn_id)
            .ok_or_else(|| CoreError::InvalidState(format!("turn `{turn_id}` is not active")))?;
        adapter
            .steer_turn(&handle, input)
            .await
            .map_err(|error| CoreError::Provider(error.to_string()))
    }

    /// Cancel a running turn; an already finished turn is not an error.
    pub async fn cancel(&self, turn_id: &str) -> Result<(), CoreError> {
        let Some((handle, adapter)) = self.run(turn_id) else {
            return Ok(());
        };
        adapter
            .cancel(&handle)
            .await
            .map_err(|error| CoreError::Provider(error.to_string()))
    }

    /// Send operator text to a live provider-native subagent of a supervised turn.
    ///
    /// Only an adapter that advertises the child steering capability is called; every other case
    /// reports the command as rejected before any provider transport is touched.
    pub async fn steer_subagent(
        &self,
        turn_id: &str,
        subagent_id: &str,
        text: &str,
    ) -> Result<(), CoreError> {
        let (handle, adapter) = self.run(turn_id).ok_or_else(|| {
            CoreError::InvalidState(format!("turn `{turn_id}` is no longer actionable"))
        })?;
        if !adapter.capabilities().supports_subagent_steer {
            return Err(CoreError::InvalidState(format!(
                "subagent steer is unsupported for provider `{}`",
                adapter.provider_id()
            )));
        }
        adapter
            .steer_subagent(&handle, subagent_id, text)
            .await
            .map_err(subagent_control_error)
    }

    /// Cancel a live provider-native subagent of a supervised turn.
    ///
    /// Only an adapter that advertises the child cancel capability is called; every other case
    /// reports the command as rejected before any provider transport is touched.
    pub async fn cancel_subagent(&self, turn_id: &str, subagent_id: &str) -> Result<(), CoreError> {
        let (handle, adapter) = self.run(turn_id).ok_or_else(|| {
            CoreError::InvalidState(format!("turn `{turn_id}` is no longer actionable"))
        })?;
        if !adapter.capabilities().supports_subagent_cancel {
            return Err(CoreError::InvalidState(format!(
                "subagent cancel is unsupported for provider `{}`",
                adapter.provider_id()
            )));
        }
        adapter
            .cancel_subagent(&handle, subagent_id)
            .await
            .map_err(subagent_control_error)
    }

    /// Cancel one running background task of a supervised turn.
    ///
    /// The adapter owns the provider-specific cancellation call and reports unavailability for a
    /// provider or task it cannot cancel; the runtime rejects the command on any failure.
    pub async fn cancel_background_task(
        &self,
        turn_id: &str,
        task_id: &str,
    ) -> Result<(), CoreError> {
        let (handle, adapter) = self.run(turn_id).ok_or_else(|| {
            CoreError::InvalidState(format!("turn `{turn_id}` is no longer actionable"))
        })?;
        adapter
            .cancel_background_task(&handle, task_id)
            .await
            .map_err(background_task_cancel_error)
    }

    /// Whether a turn is currently supervised, starting or stopping.
    pub fn is_active(&self, turn_id: &str) -> bool {
        lock(&self.state).slots.contains_key(turn_id)
    }

    /// Cancel every supervised turn, close its provider session and stop forwarding events.
    ///
    /// Cancellation runs first so the adapter reaps the child process while its session bookkeeping
    /// still exists; closing afterwards releases sessions that would otherwise outlive the runtime.
    pub async fn shutdown(&self) {
        let (tokens, active, done_receivers) = {
            let mut state = lock(&self.state);
            state.shutdown = true;
            self.shutting_down.store(true, Ordering::SeqCst);
            let mut tokens = Vec::new();
            let mut active = Vec::new();
            let mut done_receivers = Vec::new();
            for slot in state.slots.values().chain(state.agent_team_slots.values()) {
                tokens.push(slot.worker().cancel.clone());
                done_receivers.push(slot.worker().done.clone());
                if let RunSlot::Active(run) = slot {
                    run.worker
                        .cancel_cleanup_started
                        .store(true, Ordering::SeqCst);
                    active.push((
                        run.handle.clone(),
                        run.adapter.clone(),
                        run.forwarder
                            .as_ref()
                            .map(tokio::task::JoinHandle::abort_handle),
                    ));
                }
            }
            (tokens, active, done_receivers)
        };
        for token in &tokens {
            token.cancel();
        }
        let mut cleanups = Vec::new();
        for (handle, adapter, forwarder) in active {
            if let Some(forwarder) = forwarder {
                forwarder.abort();
            }
            cleanups.push(tokio::spawn(async move {
                let _ = adapter.cancel(&handle).await;
                if let Some(session_id) = handle.provider_session_id.as_deref() {
                    let _ = adapter.close_session(session_id).await;
                }
            }));
        }
        for cleanup in cleanups {
            let _ = cleanup.await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            for mut receiver in done_receivers {
                if *receiver.borrow() {
                    continue;
                }
                let _ = receiver.changed().await;
            }
        })
        .await;
        let mut state = lock(&self.state);
        state.slots.clear();
        state.agent_team_slots.clear();
        state.agent_team_parent_threads.clear();
    }

    /// Convert every turn that survived a host crash into an interrupted turn.
    ///
    /// The whole reconciliation commits in one write transaction: unfinished turns become
    /// `interrupted`, each produces a `TurnInterrupted` event on its thread stream, pending
    /// approvals are cancelled with an `ApprovalResolved` event, their threads are marked
    /// interrupted with the queue held, and queued turns are left exactly as they were. No provider
    /// is contacted, because replaying a turn that may already have run a destructive tool is worse
    /// than letting the user decide to resume it.
    pub async fn reconcile_startup(
        storage: &Storage,
        bus: &EventBus,
    ) -> Result<ReconcileReport, CoreError> {
        Self::reconcile_startup_inner(storage, bus, None).await
    }

    /// Startup reconciliation that also derives and publishes hook events for the events it
    /// commits.
    ///
    /// Hook derivation runs inside the same write transaction as the reconciliation events, so a
    /// matching external `run_hook` effect commits atomically with them and the shared tracker is
    /// only advanced after the commit. Derived hook events are published to built-in in-process
    /// subscribers after the wire frames, and the dedicated hook outbox is woken only then. The
    /// built-in `BackgroundTaskFinishedWake` subscriber is intentionally not dispatched here: the
    /// caller's `NotifyClosedBackgroundTasks` force path owns the single directed wake for armed
    /// tasks closed by startup reconciliation.
    pub(crate) async fn reconcile_startup_with_hooks(
        storage: &Storage,
        bus: &EventBus,
        hooks: &HookRegistry,
        hook_outbox: &OutboxWorker,
    ) -> Result<ReconcileReport, CoreError> {
        Self::reconcile_startup_inner(storage, bus, Some((hooks, hook_outbox))).await
    }

    async fn reconcile_startup_inner(
        storage: &Storage,
        bus: &EventBus,
        hook_pipeline: Option<(&HookRegistry, &OutboxWorker)>,
    ) -> Result<ReconcileReport, CoreError> {
        let now = crate::now_ms();
        let mut transaction = storage.begin_write().await?;
        // Acquire the tracker gate after the write transaction, matching command ordering, so a
        // concurrent actor command can never hold the write connection while waiting for the gate.
        let mut tracker_view = match hook_pipeline {
            Some((hooks, _)) => Some(hooks.begin_tracker_view().await),
            None => None,
        };
        let mut published: Vec<(String, EventEnvelope)> = Vec::new();
        let mut turns_interrupted = 0usize;
        let mut armed_closed_tasks: Vec<BackgroundTaskSummary> = Vec::new();

        let unfinished = sqlx::query(
            "SELECT turn_id, thread_id FROM proj_turns \
             WHERE status IN ('preparing', 'running', 'waiting_approval') \
             ORDER BY thread_id, ordinal",
        )
        .fetch_all(&mut *transaction)
        .await?;
        for row in &unfinished {
            let turn_id: String = row.try_get("turn_id")?;
            let thread_id: String = row.try_get("thread_id")?;
            sqlx::query(
                "UPDATE proj_turns SET status = 'interrupted', finished_at = ? WHERE turn_id = ?",
            )
            .bind(now)
            .bind(&turn_id)
            .execute(&mut *transaction)
            .await?;
            // A wait active when the host stopped is closed with the turn that owned it.
            Storage::close_turn_waits_in_tx(&mut transaction, &turn_id, "interrupted", now).await?;
            let event = ServerEvent::TurnInterrupted {
                thread_id: thread_id.clone(),
                turn_id: turn_id.clone(),
            };
            let seq = insert_event(
                &mut transaction,
                &thread_id,
                "turn_interrupted",
                &event,
                now,
            )
            .await?;
            let stream_id = thread_stream_id(&thread_id);
            published.push((
                thread_id.clone(),
                EventEnvelope {
                    seq,
                    stream_id: stream_id.clone(),
                    event,
                    hook_event_id: None,
                },
            ));
            // A host that crashed mid-turn leaves its child runs nonterminal; close each one and
            // commit its completion with the interruption so a fresh snapshot never shows a live
            // child under a terminal turn.
            let closed = subagents::close_turn_child_runs(
                &mut transaction,
                &turn_id,
                SubagentStatus::Cancelled,
                now,
            )
            .await?;
            for mut run in closed {
                // The completion frame carries the files this interrupted run wrote, computed from
                // its own items before the transaction commits, so a resumed client never needs a
                // follow-up history read to learn them.
                run.changed_files = crate::subagent_files::changed_files_in_tx(
                    &mut transaction,
                    &storage.blob_store(),
                    &run.subagent_id,
                )
                .await?;
                let event = ServerEvent::SubagentCompleted {
                    thread_id: thread_id.clone(),
                    run,
                };
                let seq = insert_event(
                    &mut transaction,
                    &thread_id,
                    "subagent_completed",
                    &event,
                    now,
                )
                .await?;
                published.push((
                    thread_id.clone(),
                    EventEnvelope {
                        seq,
                        stream_id: stream_id.clone(),
                        event,
                        hook_event_id: None,
                    },
                ));
            }
            // The same crash that interrupted the turn also froze its background tasks; each is
            // closed with the interruption so a fresh snapshot never shows a live task.
            let closed_tasks = Storage::close_running_background_tasks_for_turn_in_tx(
                &mut transaction,
                &turn_id,
                BackgroundTaskStatus::Cancelled,
                now,
            )
            .await?;
            for task in closed_tasks {
                if task.wake_policy == BackgroundTaskWakePolicy::OnCompletion {
                    armed_closed_tasks.push(task.clone());
                }
                let event = ServerEvent::BackgroundTaskUpdated { task };
                let seq = insert_event(
                    &mut transaction,
                    &thread_id,
                    "background_task_updated",
                    &event,
                    now,
                )
                .await?;
                published.push((
                    thread_id.clone(),
                    EventEnvelope {
                        seq,
                        stream_id: stream_id.clone(),
                        event,
                        hook_event_id: None,
                    },
                ));
            }
            let update = mark_thread_interrupted(&mut transaction, &thread_id, seq, now).await?;
            published.push((thread_id, update));
            turns_interrupted += 1;
        }

        // Running armed tasks whose source turn already finished have no interrupted turn to
        // resume, so close them here and report them for one host-directed wake after commit.
        let closed_armed = Storage::close_running_armed_background_tasks_in_tx(
            &mut transaction,
            BackgroundTaskStatus::Cancelled,
            now,
        )
        .await?;
        for task in closed_armed {
            let thread_id = task.thread_id.clone();
            armed_closed_tasks.push(task.clone());
            let event = ServerEvent::BackgroundTaskUpdated { task };
            let seq = insert_event(
                &mut transaction,
                &thread_id,
                "background_task_updated",
                &event,
                now,
            )
            .await?;
            published.push((
                thread_id.clone(),
                EventEnvelope {
                    seq,
                    stream_id: thread_stream_id(&thread_id),
                    event,
                    hook_event_id: None,
                },
            ));
        }

        // A host crash also freezes Agent Team child runs. Each active child becomes
        // interrupted while keeping its resumable provider session, and its committed update is
        // published on the parent thread stream.
        let active_agent_team_sql = format!(
            "SELECT {AGENT_TEAM_WORKER_COLUMNS} FROM proj_agent_team_workers \
             WHERE status IN ('preparing', 'running', 'waiting_approval') \
             ORDER BY parent_thread_id, created_at, worker_id"
        );
        let active_agent_team = sqlx::query(AssertSqlSafe(active_agent_team_sql))
            .fetch_all(&mut *transaction)
            .await?;
        for row in &active_agent_team {
            let mut run = agent_team_worker_from_row(row)?;
            let claimed = sqlx::query(
                "UPDATE proj_agent_team_workers SET status = 'interrupted', finished_at = ? \
                 WHERE worker_id = ? AND status IN ('preparing', 'running', 'waiting_approval')",
            )
            .bind(now)
            .bind(&run.worker_id)
            .execute(&mut *transaction)
            .await?;
            if claimed.rows_affected() == 0 {
                continue;
            }
            run.status = AgentTeamWorkerStatus::Interrupted;
            run.finished_at = Some(now);
            let event = ServerEvent::AgentTeamWorkerUpdated {
                worker: Box::new(run.clone()),
            };
            let seq = insert_event(
                &mut transaction,
                &run.parent_thread_id,
                "agent_team_worker_updated",
                &event,
                now,
            )
            .await?;
            sqlx::query(
                "UPDATE proj_threads SET last_event_seq = MAX(last_event_seq, ?) \
                 WHERE thread_id = ?",
            )
            .bind(seq)
            .bind(&run.parent_thread_id)
            .execute(&mut *transaction)
            .await?;
            published.push((
                run.parent_thread_id.clone(),
                EventEnvelope {
                    seq,
                    stream_id: thread_stream_id(&run.parent_thread_id),
                    event,
                    hook_event_id: None,
                },
            ));
        }
        sqlx::query(
            "UPDATE proj_agent_team_worker_turns SET status = 'interrupted', finished_at = ? \
             WHERE status NOT IN ('completed', 'failed', 'cancelled', 'interrupted')",
        )
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        // Safety sweep: no waiting row may survive host startup, even one whose turn was not in an
        // unfinished status.
        sqlx::query(
            "UPDATE proj_turn_waits SET status = 'interrupted', ended_at = ? \
             WHERE status = 'waiting'",
        )
        .bind(now)
        .execute(&mut *transaction)
        .await?;

        let mut approvals_cancelled = 0usize;
        let pending = sqlx::query(
            "SELECT approval_id, thread_id, turn_id, subagent_id, agent_team_worker_id, kind, \
             request_json, created_at \
             FROM proj_approvals WHERE status = 'pending'",
        )
        .fetch_all(&mut *transaction)
        .await?;
        for row in &pending {
            let approval_id: String = row.try_get("approval_id")?;
            let thread_id: String = row.try_get("thread_id")?;
            let turn_id: String = row.try_get("turn_id")?;
            let subagent_id: Option<String> = row.try_get("subagent_id")?;
            let agent_team_worker_id: Option<String> = row.try_get("agent_team_worker_id")?;
            let kind_raw: String = row.try_get("kind")?;
            let request_json: String = row.try_get("request_json")?;
            let created_at: i64 = row.try_get("created_at")?;

            let decision = ApprovalDecision {
                outcome: ApprovalOutcome::Cancelled,
                modified_input: None,
                answer: None,
                answers: None,
                answers_grouped: None,
            };
            sqlx::query(
                "UPDATE proj_approvals SET status = 'cancelled', decision_json = ?, resolved_at = ? \
                 WHERE approval_id = ?",
            )
            .bind(serde_json::to_string(&decision)?)
            .bind(now)
            .bind(&approval_id)
            .execute(&mut *transaction)
            .await?;

            let event = ServerEvent::ApprovalResolved {
                approval: Approval {
                    approval_id,
                    thread_id: thread_id.clone(),
                    turn_id,
                    subagent_id,
                    agent_team_worker_id: agent_team_worker_id.clone(),
                    kind: decode_wire(kind_raw)?,
                    status: ApprovalStatus::Cancelled,
                    request: serde_json::from_str::<ApprovalRequest>(&request_json)?,
                    decision: Some(decision),
                    resolved_by_client: None,
                    created_at,
                    resolved_at: Some(now),
                },
            };
            let seq = insert_event(
                &mut transaction,
                &thread_id,
                "approval_resolved",
                &event,
                now,
            )
            .await?;
            let is_agent_team_approval = agent_team_worker_id.is_some();
            let update = if is_agent_team_approval {
                sqlx::query(
                    "UPDATE proj_threads SET last_event_seq = MAX(last_event_seq, ?) \
                     WHERE thread_id = ?",
                )
                .bind(seq)
                .bind(&thread_id)
                .execute(&mut *transaction)
                .await?;
                None
            } else {
                Some(mark_thread_interrupted(&mut transaction, &thread_id, seq, now).await?)
            };
            let stream_id = thread_stream_id(&thread_id);
            published.push((
                thread_id.clone(),
                EventEnvelope {
                    seq,
                    stream_id: stream_id.clone(),
                    event,
                    hook_event_id: None,
                },
            ));
            if let Some(update) = update {
                published.push((thread_id, update));
            }
            approvals_cancelled += 1;
        }

        let queued_preserved: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM proj_turns WHERE status = 'queued'")
                .fetch_one(&mut *transaction)
                .await?;

        let mut hook_events: Vec<HookEvent> = Vec::new();
        if let Some((hooks, hook_outbox)) = hook_pipeline
            && let Some(tracker) = tracker_view.as_mut()
        {
            for (thread_id, envelope) in &published {
                let derived = hooks
                    .enqueue_in_tx(
                        &mut transaction,
                        hook_outbox,
                        tracker,
                        thread_id,
                        envelope.seq,
                        &envelope.event,
                        now,
                    )
                    .await?;
                hook_events.extend(derived);
            }
        }

        transaction.commit().await?;
        if let Some((hooks, _)) = hook_pipeline
            && let Some(tracker) = tracker_view
        {
            hooks.commit_tracker_view(tracker);
        }
        for (thread_id, envelope) in published {
            bus.set_committed_seq(&thread_id, envelope.seq);
            bus.broadcast(envelope);
        }
        if let Some((hooks, hook_outbox)) = hook_pipeline {
            // Built-in subscribers observe the derived events only after the reconciliation
            // committed. External hook effects were enqueued in the same transaction, so the
            // dedicated worker is woken only after both the commit and the wire broadcasts.
            hooks.publish_events(&hook_events);
            if !hook_events.is_empty() {
                hook_outbox.wake();
            }
        }
        // The mirror is warmed only after the cancellations above are durable and published, so an
        // approval reconciled away here can never be mirrored back into a fresh subscription.
        bus.warm_pending_approvals(storage).await?;

        Ok(ReconcileReport {
            turns_interrupted,
            approvals_cancelled,
            queued_preserved: queued_preserved as usize,
            armed_closed_tasks,
        })
    }

    async fn report_failure(&self, turn_id: &str, error_code: &str, message: String) {
        self.sink
            .agent_event(
                turn_id.to_owned(),
                NormalizedAgentEvent::TurnFailed {
                    error_code: error_code.to_owned(),
                    message,
                },
            )
            .await;
    }

    fn run(&self, turn_id: &str) -> Option<(crate::ports::TurnHandle, Arc<dyn ProviderAdapter>)> {
        match lock(&self.state).slots.get(turn_id) {
            Some(RunSlot::Active(run)) => Some((run.handle.clone(), run.adapter.clone())),
            _ => None,
        }
    }
}

fn is_terminal_status(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Completed
            | TurnStatus::Failed
            | TurnStatus::Cancelled
            | TurnStatus::Interrupted
    )
}

async fn run_steer_op(
    adapter: Arc<dyn ProviderAdapter>,
    handle: TurnHandle,
    input: SteerInput,
    token: CancelToken,
) {
    let result = tokio::select! {
        biased;
        result = adapter.steer_turn(&handle, input) => result,
        _ = token.cancelled() => return,
    };
    if let Err(error) = result {
        tracing::warn!(turn_id = %handle.turn_id, %error, "steering a turn failed");
    }
}

async fn run_approval_op(
    adapter: Arc<dyn ProviderAdapter>,
    handle: TurnHandle,
    op: AdapterOp,
    token: CancelToken,
    failure_sink: Arc<dyn RuntimeSink>,
    failure_turn: String,
) {
    let (request_id, kind, result) = match op {
        AdapterOp::RespondApproval {
            request_id,
            kind,
            decision,
        } => {
            let result = tokio::select! {
                biased;
                result = adapter.respond_approval(&handle, &request_id, decision) => result,
                _ = token.cancelled() => return,
            };
            (request_id, kind, result)
        }
        AdapterOp::RespondUserInput {
            request_id,
            kind,
            answers,
        } => {
            let result = tokio::select! {
                biased;
                result = adapter.respond_user_input(&handle, &request_id, answers) => result,
                _ = token.cancelled() => return,
            };
            (request_id, kind, result)
        }
        _ => return,
    };
    if let Err(error) = result {
        tracing::warn!(
            %request_id,
            kind = kind.as_str(),
            %error,
            "delivering a resolved approval to the provider failed"
        );
        failure_sink
            .agent_event(
                failure_turn,
                NormalizedAgentEvent::TurnFailed {
                    error_code: "approval_delivery_failed".to_owned(),
                    message: format!(
                        "the provider did not accept the {} answer: {error}",
                        kind.as_str()
                    ),
                },
            )
            .await;
    }
}

async fn run_agent_team_approval_op(
    adapter: Arc<dyn ProviderAdapter>,
    handle: TurnHandle,
    op: AdapterOp,
    token: CancelToken,
    failure_sink: Arc<dyn RuntimeSink>,
    failure_run: String,
) {
    let (request_id, kind, result) = match op {
        AdapterOp::RespondApproval {
            request_id,
            kind,
            decision,
        } => {
            let result = tokio::select! {
                biased;
                result = adapter.respond_approval(&handle, &request_id, decision) => result,
                _ = token.cancelled() => return,
            };
            (request_id, kind, result)
        }
        AdapterOp::RespondUserInput {
            request_id,
            kind,
            answers,
        } => {
            let result = tokio::select! {
                biased;
                result = adapter.respond_user_input(&handle, &request_id, answers) => result,
                _ = token.cancelled() => return,
            };
            (request_id, kind, result)
        }
        _ => return,
    };
    if let Err(error) = result {
        tracing::warn!(
            %request_id,
            kind = kind.as_str(),
            %error,
            "delivering a resolved agent-team approval to the provider failed"
        );
        failure_sink
            .agent_team_agent_event(
                failure_run,
                NormalizedAgentEvent::TurnFailed {
                    error_code: "approval_delivery_failed".to_owned(),
                    message: format!(
                        "the provider did not accept the {} answer: {error}",
                        kind.as_str()
                    ),
                },
            )
            .await;
    }
}

/// Bound a provider-reported wait id carried in a host timeout message.
fn bounded_wait_id(wait_id: &str) -> String {
    const MAX_BYTES: usize = 128;
    if wait_id.len() <= MAX_BYTES {
        return wait_id.to_owned();
    }
    let mut end = MAX_BYTES;
    while !wait_id.is_char_boundary(end) {
        end -= 1;
    }
    wait_id[..end].to_owned()
}

/// Owns one host deadline timer and aborts it when dropped, including forwarder cancellation.
struct WaitDeadlineGuard {
    wait_id: String,
    handle: tokio::task::AbortHandle,
}

impl Drop for WaitDeadlineGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Arm one host deadline timer for `wait_id`, replacing and aborting any tracked timer.
fn arm_wait_deadline(
    turn_id: String,
    wait_id: String,
    deadline_at: i64,
    sink: Arc<dyn RuntimeSink>,
    token: CancelToken,
) -> WaitDeadlineGuard {
    let handle = spawn_wait_deadline(turn_id, wait_id.clone(), deadline_at, sink, token);
    WaitDeadlineGuard { wait_id, handle }
}

/// Fail a turn whose live background wait outlived its deadline, then cancel its worker.
fn spawn_wait_deadline(
    turn_id: String,
    wait_id: String,
    deadline_at: i64,
    sink: Arc<dyn RuntimeSink>,
    token: CancelToken,
) -> tokio::task::AbortHandle {
    tokio::spawn(async move {
        let wait_ms = deadline_at.saturating_sub(crate::now_ms()).max(0) as u64;
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        sink.agent_event(
            turn_id,
            NormalizedAgentEvent::TurnFailed {
                error_code: "background_wait_timeout".to_owned(),
                message: format!("background wait {wait_id} exceeded its deadline"),
            },
        )
        .await;
        token.cancel();
    })
    .abort_handle()
}

/// Ask an adapter to cancel one turn, bounded so a stuck provider can never pin its slot.
async fn cancel_adapter_with_timeout(
    adapter: &dyn ProviderAdapter,
    handle: &TurnHandle,
    turn_id: &str,
    context: &'static str,
) {
    match tokio::time::timeout(CANCEL_TIMEOUT, adapter.cancel(handle)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(%turn_id, %error, context, "cancelling a turn failed");
        }
        Err(_) => {
            tracing::warn!(
                %turn_id,
                context,
                timeout_ms = u64::try_from(CANCEL_TIMEOUT.as_millis()).unwrap_or(u64::MAX),
                "cancelling a turn timed out"
            );
        }
    }
}

async fn insert_event(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    thread_id: &str,
    event_type: &str,
    event: &ServerEvent,
    now: i64,
) -> Result<i64, CoreError> {
    let result = sqlx::query(
        "INSERT INTO events (event_id, stream_id, schema_version, event_type, payload_json, created_at) \
         VALUES (?, ?, 1, ?, ?, ?)",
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

/// Mark a thread interrupted and return the committed status event for the same transaction.
async fn mark_thread_interrupted(
    transaction: &mut sqlx::Transaction<'_, Sqlite>,
    thread_id: &str,
    seq: i64,
    now: i64,
) -> Result<EventEnvelope, CoreError> {
    sqlx::query(
        "UPDATE proj_threads SET status = 'interrupted', completed_at = NULL, queue_held = 1, \
         last_event_seq = ?, updated_at = ? WHERE thread_id = ?",
    )
    .bind(seq)
    .bind(now)
    .bind(thread_id)
    .execute(&mut **transaction)
    .await?;
    // The interrupted row travels with the same transaction as the turn that ended, so a client
    // subscribing from its committed sequence observes the new status without a refetch.
    let sql = format!("SELECT {THREAD_COLUMNS} FROM proj_threads WHERE thread_id = ?");
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(thread_id)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or(CoreError::NotFound)?;
    let event = ServerEvent::ThreadUpdated {
        thread: thread_from_row(&row)?,
    };
    let update_seq = insert_event(transaction, thread_id, "thread_updated", &event, now).await?;
    sqlx::query("UPDATE proj_threads SET last_event_seq = ? WHERE thread_id = ?")
        .bind(update_seq)
        .bind(thread_id)
        .execute(&mut **transaction)
        .await?;
    Ok(EventEnvelope {
        seq: update_seq,
        stream_id: thread_stream_id(thread_id),
        event,
        hook_event_id: None,
    })
}

fn decode_wire<T: serde::de::DeserializeOwned>(raw: String) -> Result<T, CoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(raw))?)
}

/// Maps a failed child control onto the wire code that describes why it was rejected.
///
/// An adapter that reports the capability as unavailable is an invalid state for the addressed run
/// rather than a provider failure, so a client can render it beside the disable reason.
fn subagent_control_error(error: AdapterError) -> CoreError {
    match error {
        AdapterError::Unsupported(message) => {
            CoreError::InvalidState(format!("subagent control is unsupported: {message}"))
        }
        other => CoreError::Provider(other.to_string()),
    }
}

/// Maps a failed background task cancellation onto the wire code that describes why it failed.
pub(crate) fn background_task_cancel_error(error: AdapterError) -> CoreError {
    match error {
        AdapterError::Unsupported(message) => CoreError::InvalidState(message),
        other => CoreError::Provider(other.to_string()),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock_or_recover()
}

/// Builds the extra environment for one provider turn, including Braid CLI coordinates.
fn build_turn_env(
    thread_id: &str,
    workspace_id: &str,
    project_id: &str,
    cli_env: Option<&crate::runtime::HostCliEnv>,
    proxy_env: &crate::proxy::ProxyEnv,
) -> Vec<(String, String)> {
    let mut env = vec![
        (
            crate::runtime::session_processes::SESSION_PROCESS_TAG_ENV.to_owned(),
            thread_id.to_owned(),
        ),
        ("BRAID_THREAD_ID".to_owned(), thread_id.to_owned()),
        ("BRAID_WORKSPACE_ID".to_owned(), workspace_id.to_owned()),
        ("BRAID_PROJECT_ID".to_owned(), project_id.to_owned()),
    ];
    if let Some(cli) = cli_env {
        env.push(("BRAID_HOST_URL".to_owned(), cli.host_url.clone()));
        env.push(("BRAID_TOKEN".to_owned(), cli.token.clone()));
    }
    proxy_env.extend_into(&mut env);
    env
}

/// Builds the extra environment for one Agent Team leaf turn.
///
/// A leaf child receives the parent thread coordinates plus `BRAID_AGENT_TEAM_LEAF=1`, and never the
/// host CLI control credential, so it cannot dispatch a nested Agent Team run.
fn build_agent_team_turn_env(
    thread_id: &str,
    workspace_id: &str,
    project_id: &str,
    proxy_env: &crate::proxy::ProxyEnv,
    agent_team_leaf: bool,
) -> Vec<(String, String)> {
    let mut env = vec![
        (
            crate::runtime::session_processes::SESSION_PROCESS_TAG_ENV.to_owned(),
            thread_id.to_owned(),
        ),
        ("BRAID_THREAD_ID".to_owned(), thread_id.to_owned()),
        ("BRAID_WORKSPACE_ID".to_owned(), workspace_id.to_owned()),
        ("BRAID_PROJECT_ID".to_owned(), project_id.to_owned()),
    ];
    if agent_team_leaf {
        env.push(("BRAID_AGENT_TEAM_LEAF".to_owned(), "1".to_owned()));
    }
    proxy_env.extend_into(&mut env);
    env
}

#[cfg(test)]
mod cli_env_tests {
    use super::build_turn_env;
    use crate::runtime::HostCliEnv;

    #[test]
    fn provider_turn_env_carries_cli_coordinates_and_optional_host_credential() {
        let proxy = crate::proxy::ProxyEnv::for_relay("http://127.0.0.1:9999");
        let without = build_turn_env("t1", "w1", "p1", None, &proxy);
        assert!(without.contains(&("BRAID_THREAD_ID".to_owned(), "t1".to_owned())));
        assert!(without.contains(&("BRAID_WORKSPACE_ID".to_owned(), "w1".to_owned())));
        assert!(without.contains(&("BRAID_PROJECT_ID".to_owned(), "p1".to_owned())));
        assert!(!without.iter().any(|(key, _)| key == "BRAID_TOKEN"));
        assert!(without.contains(&("HTTPS_PROXY".to_owned(), "http://127.0.0.1:9999".to_owned())));
        assert!(without.contains(&(
            "NO_PROXY".to_owned(),
            crate::proxy::LOOPBACK_NO_PROXY.to_owned()
        )));
        let with = build_turn_env(
            "t1",
            "w1",
            "p1",
            Some(&HostCliEnv {
                host_url: "http://127.0.0.1:7420".to_owned(),
                token: "secret".to_owned(),
            }),
            &proxy,
        );
        assert!(with.contains(&(
            "BRAID_HOST_URL".to_owned(),
            "http://127.0.0.1:7420".to_owned()
        )));
        assert!(with.contains(&("BRAID_TOKEN".to_owned(), "secret".to_owned())));
    }
}
