//! Adapter for the optional Claude Agent SDK bridge sidecar.
//!
//! The sidecar is one child process speaking newline-delimited JSON. A turn is started with a
//! `turn.start` request carrying its own working directory, environment and permission mode, and
//! the sidecar answers with notifications tagged by `turn_id`. Because several turns share the
//! process, cancellation sends `turn.cancel` and leaves the child running; only
//! [`ProviderAdapter::close_session`] terminates it.
//!
//! The child is spawned lazily on the first turn and reused until it exits or the session closes.
//! A dedicated writer task owns the child's stdin so concurrent `start_turn` calls never interleave
//! frames, and a reader task dispatches each notification to the channel of its own turn.
//!
//! Provider-native SDK hook callbacks (`options.hooks`, such as `PreToolUse` or `PermissionRequest`)
//! are interception/decision callbacks that belong to the provider adapter layer and never enter
//! the observation-only host `hooks.toml`. Host observation events come from the sidecar's
//! normalized notification stream, so `turn.start` intentionally carries no `hooks` field and the
//! adapter exposes no provider-hook configuration.

use braid_core::sync::MutexRecovery;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderSessionCleanup, SteerAck,
    SteerInput, TurnContext, TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, BackgroundTaskStatus,
    BackgroundTaskSummary, PermissionMode, SubagentCapabilities, SubagentItemKind, SubagentStatus,
    ToolCallMetadata, ToolCallStatus, TurnUsage,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};

use crate::acp::browser_mcp::{self, BrowserMcpBinding};
use crate::agent_session_cleanup;
use crate::executable;
use crate::process::{self, ActivityMonitor, ManagedProcess, WatchdogTimeouts};

/// Bounded queue between callers and the task that owns the child's stdin.
const OUTBOUND_QUEUE: usize = 64;

/// Budget for one sidecar request whose answer the caller waits on, such as a task stop.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Default idle budget before a shared sidecar with no turns is reaped.
const DEFAULT_IDLE_REAP: Duration = Duration::from_secs(60);

/// Per-turn delivery state of one shared sidecar, keyed by Braid turn id.
///
/// The monitor travels with the sender because one sidecar serves several turns, so each turn owns
/// its own silence budget even though they share the process. The provider session id keeps a
/// session close scoped to that session's turns instead of the whole shared child.
#[derive(Clone)]
struct TurnSink {
    tx: mpsc::Sender<NormalizedAgentEvent>,
    monitor: Arc<ActivityMonitor>,
    /// Wakes the turn's watchdog immediately once the turn ends or is cancelled.
    wake: Arc<tokio::sync::Notify>,
    session_id: Option<String>,
}

/// One registered turn: its sink plus the post-terminal state that keeps the sink routable.
struct TurnEntry {
    sink: TurnSink,
    /// Whether the turn already received its terminal event.
    terminal: bool,
    /// Live background task ids of the turn; a terminal status removes its id.
    background_jobs: HashSet<String>,
}

/// Per-turn event senders of one shared sidecar plus when the child became turn-free.
#[derive(Default)]
struct TurnState {
    turns: HashMap<String, TurnEntry>,
    idle_since: Option<Instant>,
}

impl TurnState {
    fn new() -> Self {
        Self {
            turns: HashMap::new(),
            idle_since: Some(Instant::now()),
        }
    }

    fn refresh_idle(&mut self) {
        if self.turns.is_empty() && self.idle_since.is_none() {
            self.idle_since = Some(Instant::now());
        }
    }
}

/// Shared per-turn routing state of one shared sidecar.
type TurnSenders = Arc<Mutex<TurnState>>;

/// Outstanding JSON-RPC requests awaiting their answer, keyed by request id.
type PendingMap = HashMap<u64, oneshot::Sender<Result<Value, AdapterError>>>;
type PendingRequests = Arc<Mutex<PendingMap>>;

/// A running sidecar and the turns it currently serves.
struct Sidecar {
    process: Arc<ManagedProcess>,
    outbound: mpsc::Sender<Value>,
    turns: TurnSenders,
    pending: PendingRequests,
    next_request_id: AtomicU64,
}

impl Sidecar {
    /// Queues one request frame for the writer task.
    async fn send(&self, frame: Value) -> Result<(), AdapterError> {
        self.outbound.send(frame).await.map_err(|_| {
            AdapterError::Io("Claude SDK bridge sidecar is no longer accepting frames".to_owned())
        })
    }

    /// Sends one JSON-RPC request and awaits its matching response within `timeout`.
    ///
    /// A sidecar that answers with a JSON-RPC error, exits before answering, or stays silent past
    /// the budget fails the call instead of leaving the caller waiting on a closed request.
    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, AdapterError> {
        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (answer_tx, answer_rx) = oneshot::channel();
        self.lock_pending().insert(id, answer_tx);
        let sent = self
            .send(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": params,
            }))
            .await;
        if let Err(error) = sent {
            self.lock_pending().remove(&id);
            return Err(error);
        }
        match tokio::time::timeout(timeout, answer_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(AdapterError::Io(format!(
                "Claude SDK bridge dropped the {method} request before answering"
            ))),
            Err(_) => {
                self.lock_pending().remove(&id);
                Err(AdapterError::Io(format!(
                    "Claude SDK bridge did not answer {method} within {} ms",
                    timeout.as_millis()
                )))
            }
        }
    }

    fn lock_pending(&self) -> std::sync::MutexGuard<'_, PendingMap> {
        self.pending.lock_or_recover()
    }

    fn register(&self, turn_id: String, sink: TurnSink) {
        let mut state = self.lock_turns();
        state.turns.insert(
            turn_id,
            TurnEntry {
                sink,
                terminal: false,
                background_jobs: HashSet::new(),
            },
        );
        state.idle_since = None;
    }

    fn forget(&self, turn_id: &str) {
        let mut state = self.lock_turns();
        if state.turns.remove(turn_id).is_some() {
            state.refresh_idle();
        }
    }

    fn sink(&self, turn_id: &str) -> Option<TurnSink> {
        self.lock_turns()
            .turns
            .get(turn_id)
            .map(|entry| entry.sink.clone())
    }

    /// Whether the shared sidecar can be terminated for one tracked task without destroying
    /// active work or stranding another tracked background task.
    ///
    /// The owning turn and every sibling turn must already be terminal, and the target task must
    /// be the only tracked live background job across the whole sidecar so no other task row is
    /// killed without a terminal update.
    fn can_kill_for_task(&self, turn_id: &str, task_id: &str) -> bool {
        let state = self.lock_turns();
        let Some(owner) = state.turns.get(turn_id) else {
            return false;
        };
        if !owner.terminal || !owner.background_jobs.contains(task_id) {
            return false;
        }
        let mut live_jobs = 0;
        for (other_id, entry) in &state.turns {
            if other_id != turn_id && !entry.terminal {
                return false;
            }
            live_jobs += entry.background_jobs.len();
        }
        live_jobs == 1
    }

    /// Drops one task from the live set, removing its turn sink once a terminal turn has no tasks
    /// left so the idle timer can run.
    fn forget_background_task(&self, turn_id: &str, task_id: &str) {
        let mut state = self.lock_turns();
        let remove_turn = match state.turns.get_mut(turn_id) {
            Some(entry) => {
                entry.background_jobs.remove(task_id);
                entry.terminal && entry.background_jobs.is_empty()
            }
            None => false,
        };
        if remove_turn && state.turns.remove(turn_id).is_some() {
            state.refresh_idle();
        }
    }

    /// Removes the turns bound to one provider session so closing it leaves sibling sessions and
    /// the shared sidecar running.
    fn take_session(&self, session_id: &str) -> Vec<(String, TurnSink)> {
        let mut state = self.lock_turns();
        let ids: Vec<String> = state
            .turns
            .iter()
            .filter(|(_, entry)| entry.sink.session_id.as_deref() == Some(session_id))
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        let mut removed = Vec::with_capacity(ids.len());
        for turn_id in ids {
            if let Some(entry) = state.turns.remove(&turn_id) {
                removed.push((turn_id, entry.sink));
            }
        }
        if !removed.is_empty() {
            state.refresh_idle();
        }
        removed
    }

    /// Remaining idle budget of the shared child, or `None` while any turn is registered.
    fn idle_wait(&self, idle: Duration) -> Option<Duration> {
        let state = self.lock_turns();
        if !state.turns.is_empty() {
            return None;
        }
        let since = state.idle_since.unwrap_or_else(Instant::now);
        Some(idle.saturating_sub(since.elapsed()))
    }

    fn lock_turns(&self) -> std::sync::MutexGuard<'_, TurnState> {
        self.turns.lock_or_recover()
    }
}

/// Drives the optional Claude Agent SDK bridge sidecar.
pub struct ClaudeSdkBridgeAdapter {
    program: Option<PathBuf>,
    args: Vec<String>,
    bundled_cli: bool,
    claude_path: Option<PathBuf>,
    watchdog: WatchdogTimeouts,
    idle_reap: Duration,
    sidecar: AsyncMutex<Option<Arc<Sidecar>>>,
    proxy_env: braid_core::proxy::ProxyEnv,
}

impl ClaudeSdkBridgeAdapter {
    /// Uses `program` as the sidecar executable with no extra arguments.
    pub fn new(program: PathBuf) -> Self {
        Self {
            program: Some(program),
            args: Vec::new(),
            bundled_cli: false,
            claude_path: None,
            watchdog: WatchdogTimeouts::default(),
            idle_reap: DEFAULT_IDLE_REAP,
            sidecar: AsyncMutex::new(None),
            proxy_env: braid_core::proxy::ProxyEnv::default(),
        }
    }

    /// Uses an explicit command and argument prefix instead of a configured executable.
    pub fn with_command(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: Some(PathBuf::from(program.into())),
            args,
            bundled_cli: false,
            claude_path: None,
            watchdog: WatchdogTimeouts::default(),
            idle_reap: DEFAULT_IDLE_REAP,
            sidecar: AsyncMutex::new(None),
            proxy_env: braid_core::proxy::ProxyEnv::default(),
        }
    }

    /// Overlays the host proxy environment on the sidecar process.
    pub fn with_proxy_env(mut self, proxy_env: &braid_core::proxy::ProxyEnv) -> Self {
        self.proxy_env = proxy_env.clone();
        self
    }

    /// Selects whether the sidecar uses its own bundled Claude Code executable.
    pub fn with_bundled_cli(mut self, bundled: bool) -> Self {
        self.bundled_cli = bundled;
        self
    }

    /// Sets the host Claude Code executable path forwarded to a non-bundled sidecar.
    pub fn with_claude_path(mut self, path: Option<PathBuf>) -> Self {
        self.claude_path = path;
        self
    }

    /// Overrides the per-turn silence budgets as `(streaming, reasoning, tool_running)`.
    ///
    /// A budget belongs to one turn. Expiry fails that turn and asks the sidecar to cancel it; the
    /// shared process stays alive for sibling and later turns.
    pub fn with_watchdog_timeouts(
        mut self,
        streaming: std::time::Duration,
        reasoning: std::time::Duration,
        tool_running: std::time::Duration,
    ) -> Self {
        self.watchdog = WatchdogTimeouts {
            streaming,
            reasoning,
            tool_running,
        };
        self
    }

    /// Overrides how long an unused shared sidecar stays alive before the idle reaper stops it.
    pub fn with_idle_reap_secs(mut self, timeout: Duration) -> Self {
        self.idle_reap = timeout;
        self
    }

    fn program(&self) -> Result<String, AdapterError> {
        self.program
            .as_ref()
            .map(|program| program.to_string_lossy().into_owned())
            .ok_or_else(|| {
                AdapterError::Spawn("Claude SDK bridge executable is not configured".to_owned())
            })
    }

    /// Returns the live sidecar, spawning it on first use or after it exited.
    async fn ensure_sidecar(&self, ctx: &TurnContext) -> Result<Arc<Sidecar>, AdapterError> {
        let mut current = self.sidecar.lock().await;
        if let Some(sidecar) = current.as_ref() {
            if !sidecar.process.has_exited() {
                return Ok(sidecar.clone());
            }
            current.take();
        }
        let program = self.program()?;
        let (process, io) =
            ManagedProcess::spawn(&program, &self.args, &ctx.cwd, self.proxy_env.entries())?;
        process::spawn_stderr_drain(io.stderr, "claude_sdk", None);

        let (outbound, mut frames) = mpsc::channel::<Value>(OUTBOUND_QUEUE);
        // The writer task owns stdin for the sidecar's whole lifetime, so several turns can queue
        // frames without racing on the pipe.
        let mut stdin = io.stdin;
        tokio::spawn(async move {
            while let Some(frame) = frames.recv().await {
                if process::write_frame(&mut stdin, &frame).await.is_err() {
                    return;
                }
            }
        });

        let turns: TurnSenders = Arc::new(Mutex::new(TurnState::new()));
        let pending: PendingRequests = Arc::new(Mutex::new(HashMap::new()));
        let reader_turns = turns.clone();
        let reader_pending = pending.clone();
        tokio::spawn(async move {
            let mut stdout = io.stdout;
            while let Ok(Some(line)) = process::read_line(&mut stdout).await {
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                // A response answers a request the host sent; a notification routes to a turn.
                if answer_pending(&reader_pending, &frame) {
                    continue;
                }
                dispatch(&reader_turns, &frame).await;
            }
            // A closed stdout leaves no request answerable, so every waiting caller fails at once
            // instead of waiting out its budget.
            let unanswered = reader_pending.lock_or_recover().drain().collect::<Vec<_>>();
            for (_, answer) in unanswered {
                let _ = answer.send(Err(AdapterError::Io(
                    "Claude SDK bridge sidecar exited before answering".to_owned(),
                )));
            }
            // A closed stdout means no turn can finish, so every registered monitor is finished and
            // its watchdog woken before the sinks are dropped. The woken watchdog returns, releases
            // its own sender and the interrupted turn observes a closed stream instead of waiting
            // out a budget that no further output can satisfy.
            let sinks: Vec<TurnSink> = {
                let mut state = reader_turns.lock_or_recover();
                let sinks: Vec<TurnSink> =
                    state.turns.drain().map(|(_, entry)| entry.sink).collect();
                if !sinks.is_empty() {
                    state.refresh_idle();
                }
                sinks
            };
            for sink in sinks {
                sink.monitor.finish();
                sink.wake.notify_one();
            }
        });

        let sidecar = Arc::new(Sidecar {
            process,
            outbound,
            turns,
            pending,
            next_request_id: AtomicU64::new(1),
        });
        *current = Some(sidecar.clone());
        Ok(sidecar)
    }

    /// Builds the `turn.start` parameters of one turn.
    ///
    /// Environment variables and the working directory stay per turn because the sidecar applies
    /// them to its own Claude query without touching its process environment. A bundled sidecar
    /// carries no `claude_path`, so it cannot be pointed at a host binary by accident. No `hooks`
    /// field is ever sent: provider hook callbacks are interception callbacks owned by the adapter
    /// layer, never host observation configuration.
    fn start_params(&self, ctx: &TurnContext) -> Value {
        let mut env = Map::new();
        for (key, value) in &ctx.env {
            env.insert(key.clone(), Value::String(value.clone()));
        }
        let claude_path = if self.bundled_cli {
            Value::Null
        } else {
            self.claude_path
                .as_ref()
                .map(|path| Value::String(path.to_string_lossy().into_owned()))
                .unwrap_or(Value::Null)
        };
        let mut params = json!({
            "turn_id": ctx.turn_id,
            "prompt": ctx.provider_user_text(),
            "cwd": ctx.cwd.to_string_lossy(),
            "env": Value::Object(env),
            "permission_mode": ctx.permission_mode.as_str(),
            "use_bundled_cli": self.bundled_cli,
            "claude_path": claude_path,
        });
        if let Some(instruction) = ctx
            .session_instructions
            .as_deref()
            .filter(|instruction| !instruction.is_empty())
        {
            params["session_instructions"] = json!(instruction);
        }
        // Provider hook callbacks are never host-configurable: `hooks.toml` is observation-only.
        debug_assert!(params.get("hooks").is_none());
        params
    }
}

/// Resolves the pending request `frame` answers, reporting whether it was a response frame.
///
/// A notification carries a `method` (or only a `type`); a JSON-RPC response carries the request
/// `id` and either a `result` or an `error`.
fn answer_pending(pending: &PendingRequests, frame: &Value) -> bool {
    if frame.get("method").is_some() {
        return false;
    }
    let Some(id) = frame.get("id").and_then(Value::as_u64) else {
        return false;
    };
    let answer = pending.lock_or_recover().remove(&id);
    let Some(answer) = answer else {
        return false;
    };
    let result = match frame.get("error") {
        Some(error) => Err(AdapterError::Protocol(
            error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Claude SDK bridge rejected the request")
                .to_owned(),
        )),
        None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
    };
    let _ = answer.send(result);
    true
}

/// Routes one sidecar notification to the turn named by its `turn_id`.
///
/// A cancelled turn loses its sender without a completion so the runtime observes a closed stream,
/// while a terminal event closes the stream right after it is delivered. Every delivered
/// notification refreshes that turn's own activity monitor, and a permission request pauses it until
/// the host answers.
async fn dispatch(turns: &TurnSenders, frame: &Value) {
    let method = frame
        .get("method")
        .or_else(|| frame.get("type"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = frame.get("params").cloned().unwrap_or(Value::Null);
    let turn_id = params
        .get("turn_id")
        .and_then(Value::as_str)
        .or_else(|| frame.get("turn_id").and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned();

    if method == "turn.cancelled" {
        if let Some(sink) = take_turn(turns, &turn_id) {
            sink.monitor.finish();
            sink.wake.notify_one();
        }
        return;
    }

    let event = match method {
        "turn.started" => NormalizedAgentEvent::TurnStarted {
            provider_session_id: string_field(&params, frame, "session_id")
                .or_else(|| string_field(&params, frame, "provider_session_id"))
                .map(str::to_owned),
        },
        "text.delta" => NormalizedAgentEvent::TextDelta {
            text: string_field(&params, frame, "text")
                .unwrap_or_default()
                .to_owned(),
            segment_id: string_field(&params, frame, "segment_id").map(str::to_owned),
        },
        "reasoning.delta" => NormalizedAgentEvent::ReasoningDelta {
            text: string_field(&params, frame, "text")
                .unwrap_or_default()
                .to_owned(),
            segment_id: string_field(&params, frame, "segment_id").map(str::to_owned),
        },
        "tool.started" => NormalizedAgentEvent::ToolStarted {
            tool_call_id: string_field(&params, frame, "tool_call_id")
                .unwrap_or_default()
                .to_owned(),
            name: string_field(&params, frame, "name")
                .unwrap_or("tool")
                .to_owned(),
            input: params.get("input").cloned().unwrap_or(Value::Null),
        },
        "tool.completed" => NormalizedAgentEvent::ToolCompleted {
            tool_call_id: string_field(&params, frame, "tool_call_id")
                .unwrap_or_default()
                .to_owned(),
            status: tool_status(string_field(&params, frame, "status")),
            output_preview: string_field(&params, frame, "output_preview").map(str::to_owned),
            exit_code: params
                .get("exit_code")
                .and_then(Value::as_i64)
                .and_then(|code| i32::try_from(code).ok()),
            metadata: params
                .get("metadata")
                .cloned()
                .and_then(|value| serde_json::from_value::<ToolCallMetadata>(value).ok()),
        },
        "subagent.started" => NormalizedAgentEvent::SubagentStarted {
            subagent_id: string_field(&params, frame, "subagent_id")
                .unwrap_or_default()
                .to_owned(),
            parent_tool_call_id: string_field(&params, frame, "parent_tool_use_id")
                .map(str::to_owned),
            title: string_field(&params, frame, "title")
                .unwrap_or_default()
                .to_owned(),
            prompt: string_field(&params, frame, "prompt")
                .unwrap_or_default()
                .to_owned(),
            capabilities: subagent_capabilities(params.get("capabilities")),
        },
        "subagent.progress" => NormalizedAgentEvent::SubagentProgress {
            subagent_id: string_field(&params, frame, "subagent_id")
                .unwrap_or_default()
                .to_owned(),
            progress: string_field(&params, frame, "progress")
                .or_else(|| string_field(&params, frame, "text"))
                .unwrap_or_default()
                .to_owned(),
        },
        "subagent.delta" => NormalizedAgentEvent::SubagentItem {
            subagent_id: string_field(&params, frame, "subagent_id")
                .unwrap_or_default()
                .to_owned(),
            kind: subagent_item_kind(string_field(&params, frame, "kind")),
            text: string_field(&params, frame, "text")
                .unwrap_or_default()
                .to_owned(),
            blob_sha256: None,
        },
        "subagent.completed" => NormalizedAgentEvent::SubagentCompleted {
            subagent_id: string_field(&params, frame, "subagent_id")
                .unwrap_or_default()
                .to_owned(),
            status: subagent_status(string_field(&params, frame, "status")),
            result_preview: string_field(&params, frame, "result_preview").map(str::to_owned),
            error_code: string_field(&params, frame, "error_code").map(str::to_owned),
        },
        "background.job.updated" => NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: string_field(&params, frame, "job_id")
                .unwrap_or_default()
                .to_owned(),
            title: None,
            command: None,
            output_preview: None,
            status: background_task_status(string_field(&params, frame, "status")),
        },
        "permission.requested" => {
            let input = params
                .get("input")
                .or_else(|| frame.get("input"))
                .cloned()
                .unwrap_or(Value::Null);
            let tool_name = string_field(&params, frame, "tool_name").map(str::to_owned);
            // A clarifying question arrives through the SDK's `canUseTool` callback exactly like a
            // tool permission; its answer must travel back as `updatedInput`, not as a bare allow.
            let is_question = tool_name.as_deref() == Some("AskUserQuestion");
            NormalizedAgentEvent::ApprovalRequested {
                request_id: string_field(&params, frame, "request_id")
                    .unwrap_or_default()
                    .to_owned(),
                kind: if is_question {
                    ApprovalKind::UserInputQuestion
                } else {
                    ApprovalKind::ToolApproval
                },
                request: ApprovalRequest {
                    tool_name,
                    command: if is_question {
                        None
                    } else {
                        input
                            .get("command")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    },
                    payload: input,
                },
            }
        }
        "context.compacted" | "context_compacted" => NormalizedAgentEvent::ContextCompacted {
            before_tokens: params
                .get("before_tokens")
                .or_else(|| frame.get("before_tokens"))
                .and_then(Value::as_u64),
            after_tokens: params
                .get("after_tokens")
                .or_else(|| frame.get("after_tokens"))
                .and_then(Value::as_u64),
            failed: params
                .get("failed")
                .or_else(|| frame.get("failed"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            reason: string_field(&params, frame, "reason").map(str::to_owned),
        },
        "context.usage" => {
            let used_tokens = params
                .get("used_tokens")
                .or_else(|| frame.get("used_tokens"))
                .and_then(Value::as_u64);
            let window_tokens = params
                .get("window_tokens")
                .or_else(|| frame.get("window_tokens"))
                .and_then(Value::as_u64);
            match (used_tokens, window_tokens) {
                (Some(used_tokens), Some(window_tokens)) if window_tokens > 0 => {
                    NormalizedAgentEvent::ContextUsageUpdated {
                        used_tokens,
                        window_tokens,
                    }
                }
                _ => return,
            }
        }
        "turn.completed" => NormalizedAgentEvent::TurnCompleted {
            usage: usage(params.get("usage").or_else(|| frame.get("usage"))),
        },
        "turn.failed" => NormalizedAgentEvent::TurnFailed {
            error_code: string_field(&params, frame, "error_code")
                .or_else(|| string_field(&params, frame, "code"))
                .unwrap_or("turn_failed")
                .to_owned(),
            message: string_field(&params, frame, "message")
                .unwrap_or("Claude SDK bridge reported a failed turn")
                .to_owned(),
        },
        _ => return,
    };
    let terminal = matches!(
        event,
        NormalizedAgentEvent::TurnCompleted { .. } | NormalizedAgentEvent::TurnFailed { .. }
    );
    let background = match &event {
        NormalizedAgentEvent::BackgroundJobUpdated { job_id, status, .. } => {
            Some((job_id.clone(), *status))
        }
        _ => None,
    };

    let (sink, remove_turn) = {
        let mut state = turns.lock_or_recover();
        let Some(entry) = state.turns.get_mut(&turn_id) else {
            return;
        };
        let mut remove_turn = false;
        if let Some((job_id, status)) = &background {
            if *status == BackgroundTaskStatus::Running {
                entry.background_jobs.insert(job_id.clone());
            } else {
                entry.background_jobs.remove(job_id);
                if entry.terminal && entry.background_jobs.is_empty() {
                    remove_turn = true;
                }
            }
        }
        if terminal {
            entry.terminal = true;
            if entry.background_jobs.is_empty() {
                remove_turn = true;
            }
        }
        (entry.sink.clone(), remove_turn)
    };
    match &event {
        NormalizedAgentEvent::ApprovalRequested { .. } => sink.monitor.pause(),
        _ if terminal => sink.monitor.finish(),
        _ => sink.monitor.touch(),
    }
    let sent = sink.tx.send(event).await.is_ok();
    if terminal && sent {
        sink.wake.notify_one();
    }
    if remove_turn {
        take_turn(turns, &turn_id);
    }
}

/// Removes one turn and records the start of the sidecar's idle window when it was the last turn.
fn take_turn(turns: &TurnSenders, turn_id: &str) -> Option<TurnSink> {
    let mut state = turns.lock_or_recover();
    let sink = state.turns.remove(turn_id).map(|entry| entry.sink);
    if sink.is_some() {
        state.refresh_idle();
    }
    sink
}

/// Reads a string field from the notification params, falling back to the frame itself.
fn string_field<'a>(params: &'a Value, frame: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .or_else(|| frame.get(key).and_then(Value::as_str))
}

/// Maps the sidecar's `usage` payload into the shared token accounting shape.
fn usage(value: Option<&Value>) -> Option<TurnUsage> {
    let value = value?;
    let input = value.get("input_tokens").and_then(Value::as_u64)?;
    let output = value.get("output_tokens").and_then(Value::as_u64)?;
    let total = value
        .get("total_tokens")
        .and_then(Value::as_u64)
        .filter(|total| *total > 0)
        .unwrap_or_else(|| input.saturating_add(output));
    Some(TurnUsage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: total,
        cost_usd: value.get("cost_usd").and_then(Value::as_f64),
        generation_ms: None,
    })
}

/// Maps the sidecar's terminal tool status string into the shared status vocabulary.
fn tool_status(status: Option<&str>) -> ToolCallStatus {
    match status {
        Some("failed") => ToolCallStatus::Failed,
        Some("cancelled" | "canceled") => ToolCallStatus::Cancelled,
        _ => ToolCallStatus::Completed,
    }
}

/// Maps one sidecar child-item kind into the shared item vocabulary.
fn subagent_item_kind(kind: Option<&str>) -> SubagentItemKind {
    match kind {
        Some("reasoning") => SubagentItemKind::Reasoning,
        Some("tool") => SubagentItemKind::Tool,
        Some("message") => SubagentItemKind::Message,
        _ => SubagentItemKind::Unknown,
    }
}

/// Maps one sidecar child-run status into the shared run vocabulary.
fn subagent_status(status: Option<&str>) -> SubagentStatus {
    match status {
        Some("running") => SubagentStatus::Running,
        Some("failed") => SubagentStatus::Failed,
        Some("cancelled" | "canceled") => SubagentStatus::Cancelled,
        _ => SubagentStatus::Completed,
    }
}

/// Maps one sidecar background-task status into the shared task vocabulary.
///
/// An unrecognized status keeps the task running rather than closing a task the operator may still
/// need to stop.
fn background_task_status(status: Option<&str>) -> BackgroundTaskStatus {
    match status {
        Some("completed") => BackgroundTaskStatus::Completed,
        Some("failed") => BackgroundTaskStatus::Failed,
        Some("cancelled" | "canceled" | "killed" | "stopped") => BackgroundTaskStatus::Cancelled,
        _ => BackgroundTaskStatus::Running,
    }
}

/// Reads the child interaction capabilities the sidecar reports.
fn subagent_capabilities(value: Option<&Value>) -> SubagentCapabilities {
    let Some(value) = value.and_then(Value::as_object) else {
        // A started notification proves child events are streaming even when the sidecar omits
        // the capability object.
        return SubagentCapabilities {
            native_child_events: true,
            ..SubagentCapabilities::default()
        };
    };
    SubagentCapabilities {
        native_child_events: value
            .get("native_child_events")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        steer: value.get("steer").and_then(Value::as_bool).unwrap_or(false),
        cancel: value
            .get("cancel")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        child_approval: value
            .get("child_approval")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        session_fork: value
            .get("session_fork")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// Fails a turn whose sidecar stream stayed silent past the current stage's budget.
///
/// The shared process is never terminated: the failed turn is forgotten, a `turn.cancel` is queued
/// for the sidecar and the next turn continues on the same child.
fn spawn_turn_watchdog(
    sidecar: Arc<Sidecar>,
    monitor: Arc<ActivityMonitor>,
    wake: Arc<tokio::sync::Notify>,
    turn_id: String,
    timeouts: WatchdogTimeouts,
    tx: mpsc::Sender<NormalizedAgentEvent>,
) {
    tokio::spawn(async move {
        let shortest = timeouts
            .streaming
            .min(timeouts.reasoning)
            .min(timeouts.tool_running);
        let tick = std::cmp::max(shortest / 4, std::time::Duration::from_millis(10));
        loop {
            tokio::select! {
                () = tokio::time::sleep(tick) => {}
                () = wake.notified() => {}
            }
            if monitor.is_finished() || monitor.is_cancelled() {
                return;
            }
            let stage = monitor.stage();
            let Some(limit) = timeouts.for_stage(stage) else {
                continue;
            };
            if monitor.idle_for() < limit {
                continue;
            }
            monitor.finish();
            let error_code = stage.timeout_error_code().to_owned();
            let _ = tx
                .send(NormalizedAgentEvent::TurnFailed {
                    error_code,
                    message: format!("claude_sdk produced no output for {} ms", limit.as_millis()),
                })
                .await;
            sidecar.forget(&turn_id);
            let _ = sidecar
                .send(json!({
                    "jsonrpc": "2.0",
                    "method": "turn.cancel",
                    "params": { "turn_id": turn_id },
                }))
                .await;
            return;
        }
    });
}

#[async_trait]
impl ProviderAdapter for ClaudeSdkBridgeAdapter {
    fn provider_id(&self) -> &'static str {
        "claude_sdk"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_active_approval: true,
            supports_queued_messages: true,
            supports_subagent_events: true,
            supports_agent_extensions: true,
            permission_modes: vec![PermissionMode::Supervised, PermissionMode::FullAccess],
            ..ProviderCapabilities::default()
        }
    }

    async fn probe_health(&self) -> ProviderHealth {
        let Some(program) = self.program.as_ref() else {
            return ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some("Claude SDK bridge executable is not configured".to_owned()),
            };
        };
        let name = program.to_string_lossy().into_owned();
        match executable::find_executable(&name) {
            Some(resolved) => ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some(resolved.to_string_lossy().into_owned()),
            },
            None => ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some(format!("`{name}` was not found")),
            },
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        Ok(vec![ModelDescriptor {
            model_id: "claude-sonnet-4-5".to_owned(),
            display_name: "Claude Sonnet 4.5".to_owned(),
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
        }])
    }

    async fn start_turn(
        &self,
        mut ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        let mut browser_binding = BrowserMcpBinding {
            provider: "claude_sdk".to_owned(),
            actor: "claude_sdk".to_owned(),
            thread_id: Some(ctx.thread_id.clone()),
            turn_id: Some(ctx.turn_id.clone()),
            project_id: None,
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: ctx.agent_team_leaf,
            agent_team_run_id: ctx.agent_team_run_id.clone(),
            agent_team_depth: ctx.agent_team_depth,
            agent_team_can_delegate: ctx.agent_team_can_delegate,
            agent_team_max_child_depth: ctx.agent_team_max_child_depth,
        };
        browser_mcp::apply_env_restrictions(&mut browser_binding, &ctx.env);
        let browser_access = if ctx.lightweight {
            None
        } else {
            browser_mcp::resolve_access(&browser_binding).await
        };
        if !ctx.lightweight && browser_binding.restricted_browser_only && browser_access.is_none() {
            return Err(AdapterError::Spawn(
                "restricted browser subagent requires a valid single-session browser token"
                    .to_owned(),
            ));
        }
        if let Some(access) = browser_access {
            ctx.env.extend(browser_mcp::stdio_env(&access));
        }
        let sidecar = self.ensure_sidecar(&ctx).await?;
        // The sender is registered before the request so an eager answer is never dropped.
        let monitor = Arc::new(ActivityMonitor::new());
        let wake = Arc::new(tokio::sync::Notify::new());
        sidecar.register(
            ctx.turn_id.clone(),
            TurnSink {
                tx: tx.clone(),
                monitor: monitor.clone(),
                wake: wake.clone(),
                session_id: ctx.provider_session_id.clone(),
            },
        );
        let frame = json!({
            "jsonrpc": "2.0",
            "method": "turn.start",
            "params": self.start_params(&ctx),
        });
        if let Err(error) = sidecar.send(frame).await {
            sidecar.forget(&ctx.turn_id);
            return Err(error);
        }
        spawn_turn_watchdog(
            sidecar,
            monitor,
            wake,
            ctx.turn_id.clone(),
            self.watchdog,
            tx,
        );
        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: ctx.provider_session_id,
        })
    }

    async fn steer_turn(
        &self,
        _handle: &TurnHandle,
        _input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        Err(AdapterError::Unsupported(
            "claude_sdk does not support steering a running turn".to_owned(),
        ))
    }

    /// Asks the sidecar to abort one turn; the shared process itself stays alive.
    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        let sidecar = self.sidecar.lock().await.clone();
        let Some(sidecar) = sidecar else {
            return Ok(());
        };
        if let Some(sink) = sidecar.sink(&handle.turn_id) {
            sink.monitor.cancel();
            sink.wake.notify_one();
        }
        // A sidecar that already exited has nothing left to cancel.
        let _ = sidecar
            .send(json!({
                "jsonrpc": "2.0",
                "method": "turn.cancel",
                "params": { "turn_id": handle.turn_id },
            }))
            .await;
        Ok(())
    }

    /// A running background task of a turn can be stopped through the SDK query's `stopTask`.
    fn can_cancel_background_task(&self, task: &BackgroundTaskSummary) -> bool {
        task.status == BackgroundTaskStatus::Running
    }

    /// Stops one background task of a turn; the turn, its other tasks and the shared sidecar stay.
    ///
    /// When the graceful sidecar request fails, times out or reports `cancelled:false` for a task
    /// the adapter tracked as a live background job, the sidecar is terminated as a last resort
    /// only when no other non-terminal turn shares it; the cancelled task is then gone with that
    /// process and the command succeeds.
    async fn cancel_background_task(
        &self,
        handle: &TurnHandle,
        task_id: &str,
    ) -> Result<(), AdapterError> {
        let sidecar = self.sidecar.lock().await.clone();
        let Some(sidecar) = sidecar else {
            return Err(AdapterError::Io(
                "Claude SDK bridge sidecar is not running".to_owned(),
            ));
        };
        let outcome = sidecar
            .request(
                "background_task.cancel",
                json!({ "turn_id": handle.turn_id, "task_id": task_id }),
                REQUEST_TIMEOUT,
            )
            .await;
        let cancelled = matches!(
            &outcome,
            Ok(result) if result.get("cancelled").and_then(Value::as_bool) == Some(true)
        );
        if cancelled {
            sidecar.forget_background_task(&handle.turn_id, task_id);
            return Ok(());
        }
        if sidecar.can_kill_for_task(&handle.turn_id, task_id) {
            {
                let mut slot = self.sidecar.lock().await;
                if slot
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &sidecar))
                {
                    slot.take();
                }
            }
            sidecar.forget_background_task(&handle.turn_id, task_id);
            sidecar.process.terminate().await;
            return Ok(());
        }
        match outcome {
            Ok(_) => Err(AdapterError::Protocol(format!(
                "claude_sdk did not cancel background task {task_id}"
            ))),
            Err(error) => Err(error),
        }
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        let sidecar = self.sidecar.lock().await.clone();
        let Some(sidecar) = sidecar else {
            return Err(AdapterError::Internal(
                "Claude SDK bridge sidecar is not running".to_owned(),
            ));
        };
        let allow = matches!(decision.outcome, ApprovalOutcome::Approved);
        let updated_input = decision.modified_input.unwrap_or(Value::Null);
        // The sidecar answers the SDK's `canUseTool` callback with `behavior`, not the host's
        // `decision` vocabulary, so the reply carries the SDK shape instead.
        let sent = sidecar
            .send(json!({
                "jsonrpc": "2.0",
                "method": "permission.respond",
                "params": {
                    "turn_id": handle.turn_id,
                    "request_id": request_id,
                    "behavior": if allow { "allow" } else { "deny" },
                    "updated_input": updated_input,
                },
            }))
            .await;
        // An unanswered approval must never leave the turn exempt from its silence budget, so the
        // watchdog is resumed even when the frame could not be queued.
        if let Some(sink) = sidecar.sink(&handle.turn_id) {
            sink.monitor.resume();
        }
        sent
    }

    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        let sidecar = self.sidecar.lock().await.clone();
        let Some(sidecar) = sidecar else {
            return Err(AdapterError::Internal(
                "Claude SDK bridge sidecar is not running".to_owned(),
            ));
        };
        // The sidecar owns the original question input, so it maps the ordered answers onto the
        // SDK's `updatedInput` shape before resolving `canUseTool`.
        let sent = sidecar
            .send(json!({
                "jsonrpc": "2.0",
                "method": "permission.respond",
                "params": {
                    "turn_id": handle.turn_id,
                    "request_id": request_id,
                    "behavior": "allow",
                    "answers": answers.groups,
                },
            }))
            .await;
        if let Some(sink) = sidecar.sink(&handle.turn_id) {
            sink.monitor.resume();
        }
        sent
    }

    /// Closes one provider session: cancels and forgets only that session's turns, leaving every
    /// other session's turns and the shared sidecar running. The idle reaper stops the sidecar once
    /// no turn needs it.
    async fn generate_lightweight(
        &self,
        request: braid_core::ports::LightweightRequest,
    ) -> Result<String, AdapterError> {
        crate::lightweight::generate_via_turn(self, request).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        let sidecar = self.sidecar.lock().await.clone();
        let Some(sidecar) = sidecar else {
            return Ok(());
        };
        for (turn_id, sink) in sidecar.take_session(session_id) {
            sink.monitor.cancel();
            sink.wake.notify_one();
            let _ = sidecar
                .send(json!({
                    "jsonrpc": "2.0",
                    "method": "turn.cancel",
                    "params": { "turn_id": turn_id },
                }))
                .await;
        }
        Ok(())
    }

    async fn delete_session_records(
        &self,
        home: &Path,
        session_id: &str,
    ) -> Result<ProviderSessionCleanup, AdapterError> {
        agent_session_cleanup::delete_claude_session_records(home, session_id)
            .map_err(AdapterError::Internal)
    }

    /// Terminates the shared sidecar once it has had no registered turns for the idle budget.
    async fn reap_idle_processes(&self) {
        self.reap_idle_once().await;
    }
}

impl ClaudeSdkBridgeAdapter {
    /// Stops the shared sidecar if it stayed turn-free past the configured idle budget.
    pub async fn reap_idle_once(&self) {
        loop {
            let wait = {
                let mut guard = self.sidecar.lock().await;
                let Some(sidecar) = guard.as_ref() else {
                    return;
                };
                if sidecar.process.has_exited() {
                    guard.take();
                    return;
                }
                let wait = sidecar.idle_wait(self.idle_reap);
                match wait {
                    None => return,
                    Some(wait) if !wait.is_zero() => wait,
                    Some(_) => {
                        let sidecar = guard.take().expect("sidecar present");
                        drop(guard);
                        sidecar.process.terminate().await;
                        return;
                    }
                }
            };
            tokio::time::sleep(wait).await;
        }
    }
}
