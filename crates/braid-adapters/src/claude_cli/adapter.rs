//! Native adapter for the Claude Code `stream-json` CLI protocol.
//!
//! The adapter starts `claude -p --output-format stream-json --input-format stream-json --verbose
//! --permission-prompt-tool stdio`, forwards the selected model and optional reasoning effort,
//! requests partial messages on every turn, writes user frames as NDJSON and answers
//! `control_request` permission prompts with `control_response` frames. Permission and interaction
//! modes are orthogonal: supervised turns prompt through `--permission-mode manual
//! --permission-prompts host` (or keep plan mode with the same host prompts), full-access plan
//! turns add `--allow-dangerously-skip-permissions` and full-access normal turns use
//! `--dangerously-skip-permissions`. Partial `thinking_delta`/`text_delta` frames and final
//! `thinking`/`text` blocks stream as reasoning and text; final content already delivered through
//! partial deltas is not repeated, because each final part is consumed from the unstreamed
//! remainder of its own stream in order. All per-session environment values, notably
//! `CLAUDE_CONFIG_DIR`, are applied to the child only.
//!
//! Provider-native hooks are provider-owned interception callbacks and stay out of the host's
//! observation-only `hooks.toml`; this adapter never registers or forwards hook configuration.
//! Observation events come only from the normalized `stream-json` frames, `--bare` keeps an
//! installed CLI's user hooks and plugins out of catalog discovery, and permission prompts stay on
//! the adapter's own `control_request` approval path.

use braid_core::sync::MutexRecovery;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::provider_message::sanitize_provider_message;
use async_trait::async_trait;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderSessionCleanup, SteerAck,
    SteerInput, TurnContext, TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, BackgroundTaskStatus,
    BackgroundTaskSummary, InteractionMode, PermissionMode, SubagentCapabilities, SubagentItemKind,
    SubagentStatus, ToolCallMetadata, ToolCallStatus,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};

use crate::acp::browser_mcp::{self, BrowserMcpBinding};
use crate::agent_session_cleanup;
use crate::executable;
use crate::process::{
    self, ActivityMonitor, ActivityStage, ManagedProcess, StderrAuthProbe, WatchdogTimeouts,
};

use super::protocol;

/// Protocol flags every interactive `stream-json` turn needs.
const BASE_ARGS: [&str; 8] = [
    "-p",
    "--output-format",
    "stream-json",
    "--input-format",
    "stream-json",
    "--verbose",
    "--permission-prompt-tool",
    "stdio",
];

/// Discovery flags: `--bare` keeps the installed CLI from loading user hooks and plugins while the
/// model catalog is read over the control channel. Discovery is the only place `--bare` is used;
/// turns keep the provider's own hooks/plugins in the provider layer and never receive host hook
/// configuration.
const DISCOVERY_ARGS: [&str; 7] = [
    "--bare",
    "-p",
    "--output-format",
    "stream-json",
    "--input-format",
    "stream-json",
    "--verbose",
];

/// Upper bound on one catalog discovery, covering the model list plus every settings read.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// Upper bound on one outbound control request round trip, such as a `stop_task`.
const CONTROL_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Which stream a partial delta belongs to.
///
/// Assistant text and thinking are tracked separately because a final `assistant` message carries
/// both block kinds in its own block order, while each stream keeps its own chunk order.
#[derive(Clone, Copy)]
enum DeltaStream {
    Text,
    Reasoning,
}

/// Mutable state of one provider-native child run launched by a `Task` tool call.
#[derive(Default)]
struct ChildRunState {
    completed: bool,
    /// Child text already delivered through partial frames, used to suppress the repeated final
    /// `assistant` text block.
    streamed_text: String,
    /// Child thinking already delivered through partial frames, used to suppress the repeated final
    /// `assistant` thinking block.
    streamed_reasoning: String,
}

/// Per-turn state shared by the reader, watchdog and public adapter calls.
struct TurnRuntime {
    process: Arc<ManagedProcess>,
    stdin: AsyncMutex<ChildStdin>,
    session: Mutex<Option<String>>,
    pending: Mutex<HashMap<String, Value>>,
    /// Outbound control requests awaiting the CLI's `control_response`, keyed by request id.
    pending_requests: Mutex<HashMap<String, oneshot::Sender<Result<Value, AdapterError>>>>,
    monitor: Arc<ActivityMonitor>,
    /// Assistant text already delivered through partial frames, used to suppress the repeated
    /// final `assistant` text.
    streamed_text: Mutex<String>,
    /// The id of the assistant message whose blocks are currently streaming, taken from the last
    /// `message_start` frame, so segment ids stay distinct across messages of one turn.
    streamed_message_id: Mutex<Option<String>>,
    /// Thinking already delivered through partial frames, used to suppress the repeated final
    /// `assistant` thinking block.
    streamed_reasoning: Mutex<String>,
    /// Native child runs launched by a `Task` tool call, keyed by that tool call id.
    children: Mutex<HashMap<String, ChildRunState>>,
    /// CLI shell tasks (`local_bash`) of this turn, correlated with the tool calls that launched
    /// them, and the subset the CLI keeps running in the background.
    shell_tasks: Mutex<ShellTasks>,
    /// A resumed CLI replays a pending background-task notification as an internal turn and emits
    /// an empty `result` before processing the next user prompt; those replay frames are dropped
    /// until that result closes the replayed turn.
    replaying_notification: AtomicBool,
    /// The model this turn selected, so its row of a `result` frame's `modelUsage` wins and a
    /// cached context window is scoped to this model.
    model: Option<String>,
    /// Occupancy of the latest main `assistant` frame of this turn.
    context_used: Mutex<Option<u64>>,
    /// Model context-window limits shared across turns, keyed by provider session id and model id.
    context_windows: Arc<Mutex<HashMap<(String, String), u64>>>,
}

/// Shell task correlation of one turn.
///
/// The CLI identifies a shell task by its own `task_id` while Braid identifies the task by the
/// `tool_use_id` of the launching tool call, so both directions are tracked. Only tasks the CLI
/// reports as backgrounded emit provider job lifecycle updates: a foreground shell is represented
/// by its still-running tool call instead.
#[derive(Default)]
struct ShellTasks {
    tool_to_cli: HashMap<String, String>,
    cli_to_tool: HashMap<String, String>,
    backgrounded: HashSet<String>,
}

impl ShellTasks {
    fn start(&mut self, tool_use_id: &str, cli_task_id: &str, backgrounded: bool) {
        self.tool_to_cli
            .insert(tool_use_id.to_owned(), cli_task_id.to_owned());
        self.cli_to_tool
            .insert(cli_task_id.to_owned(), tool_use_id.to_owned());
        self.set_backgrounded(tool_use_id, backgrounded);
    }

    fn set_backgrounded(&mut self, tool_use_id: &str, backgrounded: bool) {
        if backgrounded {
            self.backgrounded.insert(tool_use_id.to_owned());
        } else {
            self.backgrounded.remove(tool_use_id);
        }
    }

    /// Removes one CLI task and returns the tool call that launched it.
    fn finish(&mut self, cli_task_id: &str) -> Option<String> {
        let tool_use_id = self.cli_to_tool.remove(cli_task_id)?;
        self.tool_to_cli.remove(&tool_use_id);
        self.backgrounded.remove(&tool_use_id);
        Some(tool_use_id)
    }

    /// Whether another mapped or backgrounded shell task exists besides `cli_task_id`.
    fn has_other_task(&self, cli_task_id: &str) -> bool {
        let target_tool = self.cli_to_tool.get(cli_task_id);
        self.cli_to_tool.keys().any(|id| id != cli_task_id)
            || self
                .tool_to_cli
                .keys()
                .any(|tool| Some(tool) != target_tool)
            || self
                .backgrounded
                .iter()
                .any(|tool| Some(tool) != target_tool)
    }

    /// Drops every task correlation of a process that was terminated.
    fn clear(&mut self) {
        self.tool_to_cli.clear();
        self.cli_to_tool.clear();
        self.backgrounded.clear();
    }
}

impl TurnRuntime {
    async fn write(&self, frame: &Value) -> Result<(), AdapterError> {
        let mut stdin = self.stdin.lock().await;
        process::write_frame(&mut stdin, frame).await
    }

    fn streamed(&self, stream: DeltaStream) -> &Mutex<String> {
        match stream {
            DeltaStream::Text => &self.streamed_text,
            DeltaStream::Reasoning => &self.streamed_reasoning,
        }
    }

    /// Records `text` as a live partial delta of `stream`.
    fn record_streamed(&self, stream: DeltaStream, text: &str) {
        self.streamed(stream).lock_or_recover().push_str(text);
    }

    /// Consumes `text` from the unstreamed remainder of `stream` when it was already delivered as
    /// partial deltas.
    ///
    /// Final parts arrive in streaming order, so each part is matched against the front of the
    /// remainder. A part the stream never produced is not consumed and is published as new
    /// content, which keeps a genuinely repeated later message from being suppressed.
    fn take_streamed(&self, stream: DeltaStream, text: &str) -> bool {
        let mut streamed = self.streamed(stream).lock_or_recover();
        if !streamed.starts_with(text) {
            return false;
        }
        streamed.drain(..text.len());
        true
    }

    /// Registers a child run, reporting whether it is new.
    fn start_child(&self, tool_call_id: &str) -> bool {
        self.children
            .lock_or_recover()
            .insert(
                tool_call_id.to_owned(),
                ChildRunState {
                    completed: false,
                    ..ChildRunState::default()
                },
            )
            .is_none()
    }

    /// Records `text` as a live partial delta of one child stream.
    fn record_child_streamed(&self, child: &str, kind: SubagentItemKind, text: &str) {
        let mut children = self.children.lock_or_recover();
        let Some(run) = children.get_mut(child) else {
            return;
        };
        match kind {
            SubagentItemKind::Message => run.streamed_text.push_str(text),
            SubagentItemKind::Reasoning => run.streamed_reasoning.push_str(text),
            _ => {}
        }
    }

    /// Consumes `text` from one child's unstreamed remainder when a partial delta already delivered
    /// it, mirroring the parent stream's final-block suppression.
    fn take_child_streamed(&self, child: &str, kind: SubagentItemKind, text: &str) -> bool {
        let mut children = self.children.lock_or_recover();
        let Some(run) = children.get_mut(child) else {
            return false;
        };
        let streamed = match kind {
            SubagentItemKind::Message => &mut run.streamed_text,
            SubagentItemKind::Reasoning => &mut run.streamed_reasoning,
            _ => return false,
        };
        if !streamed.starts_with(text) {
            return false;
        }
        streamed.drain(..text.len());
        true
    }

    /// Whether a run was launched for this tool call id.
    fn is_child(&self, tool_call_id: &str) -> bool {
        self.children.lock_or_recover().contains_key(tool_call_id)
    }

    /// Marks one child run completed, reporting whether this call is the first terminal one.
    fn finish_child(&self, tool_call_id: &str) -> bool {
        let mut children = self.children.lock_or_recover();
        let Some(run) = children.get_mut(tool_call_id) else {
            return false;
        };
        if run.completed {
            return false;
        }
        run.completed = true;
        true
    }

    /// Marks every still-open child run completed and returns their ids.
    fn finish_open_children(&self) -> Vec<String> {
        let mut children = self.children.lock_or_recover();
        children
            .iter_mut()
            .filter(|(_, run)| !run.completed)
            .map(|(tool_call_id, run)| {
                run.completed = true;
                tool_call_id.clone()
            })
            .collect()
    }

    fn shell_tasks(&self) -> std::sync::MutexGuard<'_, ShellTasks> {
        self.shell_tasks.lock_or_recover()
    }

    /// Whether a resumed CLI is replaying a pending background-task notification.
    fn replaying_notification(&self) -> bool {
        self.replaying_notification.load(Ordering::SeqCst)
    }

    fn begin_notification_replay(&self) {
        self.replaying_notification.store(true, Ordering::SeqCst);
    }

    fn end_notification_replay(&self) {
        self.replaying_notification.store(false, Ordering::SeqCst);
    }

    /// Records a CLI shell task and the tool call that launched it.
    fn start_shell_task(&self, tool_use_id: &str, cli_task_id: &str, backgrounded: bool) {
        self.shell_tasks()
            .start(tool_use_id, cli_task_id, backgrounded);
    }

    /// Whether the CLI runs this shell task in the background.
    fn is_background_shell_task(&self, tool_use_id: &str) -> bool {
        self.shell_tasks().backgrounded.contains(tool_use_id)
    }

    /// Whether the CLI process still owns a backgrounded shell task that can outlive the turn.
    fn has_live_background_tasks(&self) -> bool {
        !self.shell_tasks().backgrounded.is_empty()
    }

    /// Forgets every shell task of a CLI process that was terminated.
    fn clear_shell_tasks(&self) {
        self.shell_tasks().clear();
    }

    /// Applies a backgrounded transition reported by the CLI.
    fn set_shell_task_backgrounded(&self, tool_use_id: &str, backgrounded: bool) {
        self.shell_tasks()
            .set_backgrounded(tool_use_id, backgrounded);
    }

    /// Resolves the CLI task id of a Braid task id, which is the launching `tool_use_id`.
    fn cli_task_for_tool(&self, tool_use_id: &str) -> Option<String> {
        self.shell_tasks().tool_to_cli.get(tool_use_id).cloned()
    }

    /// Resolves the launching `tool_use_id` of a CLI task id.
    fn tool_for_cli_task(&self, cli_task_id: &str) -> Option<String> {
        self.shell_tasks().cli_to_tool.get(cli_task_id).cloned()
    }

    /// Removes one finished CLI shell task and returns the tool call that launched it.
    fn finish_shell_task(&self, cli_task_id: &str) -> Option<String> {
        self.shell_tasks().finish(cli_task_id)
    }

    /// Whether another mapped or backgrounded shell task would die with this CLI process.
    fn has_sibling_shell_task(&self, cli_task_id: &str) -> bool {
        self.shell_tasks().has_other_task(cli_task_id)
    }

    /// Registers an outbound control request awaiting its `control_response`.
    fn register_request(
        &self,
        request_id: String,
    ) -> oneshot::Receiver<Result<Value, AdapterError>> {
        let (sender, receiver) = oneshot::channel();
        self.pending_requests
            .lock_or_recover()
            .insert(request_id, sender);
        receiver
    }

    fn forget_request(&self, request_id: &str) {
        self.pending_requests.lock_or_recover().remove(request_id);
    }

    /// Completes the pending control request `request_id` with the CLI's answer.
    fn resolve_request(&self, request_id: &str, result: Result<Value, AdapterError>) {
        let sender = self.pending_requests.lock_or_recover().remove(request_id);
        if let Some(sender) = sender {
            let _ = sender.send(result);
        }
    }

    /// Records the main `assistant` frame's context occupancy for this turn.
    fn record_context_used(&self, used: u64) {
        *self.context_used.lock_or_recover() = Some(used);
    }

    /// Occupancy last reported by a main `assistant` frame of this turn.
    fn context_used(&self) -> Option<u64> {
        *self.context_used.lock_or_recover()
    }

    /// The provider session a `result` frame belongs to: its own `session_id`, else the turn's.
    fn result_session(&self, frame: &Value) -> Option<String> {
        frame
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.session.lock_or_recover().clone())
    }

    /// Cached model context-window limit for `session` and this turn's selected model.
    ///
    /// Windows are keyed by both session and model, so switching models in one session never
    /// reuses the previous model's window.
    fn cached_context_window(&self, session: Option<String>) -> Option<u64> {
        let session = session.or_else(|| self.session.lock_or_recover().clone())?;
        let model = self.model.clone()?;
        self.context_windows
            .lock_or_recover()
            .get(&(session, model))
            .copied()
    }

    /// Cached context-window limit of the turn's own provider session and model.
    fn context_window(&self) -> Option<u64> {
        self.cached_context_window(None)
    }

    /// Caches the context-window limit a `result` frame reported for its session and model.
    ///
    /// The frame's own `session_id` wins over the session the turn already knew, and the entry is
    /// scoped to this turn's model so another model's limit stays unknown until its own result
    /// reports one.
    fn remember_context_window(&self, frame: &Value) -> Option<u64> {
        let window = protocol::model_context_window(frame, self.model.as_deref())?;
        let session = self.result_session(frame)?;
        let model = self.model.clone()?;
        self.context_windows
            .lock_or_recover()
            .insert((session, model), window);
        Some(window)
    }
}

/// Live turns of one adapter instance, keyed by Braid turn id.
#[derive(Default)]
struct TurnTable {
    turns: Mutex<HashMap<String, Arc<TurnRuntime>>>,
}

impl TurnTable {
    fn insert(&self, turn_id: String, runtime: Arc<TurnRuntime>) {
        self.turns.lock_or_recover().insert(turn_id, runtime);
    }

    fn get(&self, turn_id: &str) -> Option<Arc<TurnRuntime>> {
        self.turns.lock_or_recover().get(turn_id).cloned()
    }

    fn remove(&self, turn_id: &str) -> Option<Arc<TurnRuntime>> {
        self.turns.lock_or_recover().remove(turn_id)
    }

    /// Removes and returns the turns bound to a provider session so their child processes can be
    /// released before a new process resumes that session; a resumed session's rollout writer
    /// lock is only released when the previous process exits.
    fn take_session(&self, session: Option<&str>) -> Vec<Arc<TurnRuntime>> {
        let Some(session) = session else {
            return Vec::new();
        };
        let mut turns = self.turns.lock_or_recover();
        let ids: Vec<String> = turns
            .iter()
            .filter(|(_, runtime)| runtime.session.lock_or_recover().as_deref() == Some(session))
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|turn_id| turns.remove(&turn_id))
            .collect()
    }

    /// Removes the turns that finished at least `idle` ago so the idle reaper can release them.
    ///
    /// Active turns stay tracked because their monitor has not reached a terminal state, and a
    /// finished turn with a live backgrounded shell task stays tracked so the CLI process keeps
    /// owning that task until its terminal frame drops the correlation.
    fn take_idle(&self, idle: Duration) -> Vec<Arc<TurnRuntime>> {
        let mut turns = self.turns.lock_or_recover();
        let ids: Vec<String> = turns
            .iter()
            .filter(|(_, runtime)| {
                runtime.monitor.idle_wait(idle) == Some(Duration::ZERO)
                    && !runtime.has_live_background_tasks()
            })
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|turn_id| turns.remove(&turn_id))
            .collect()
    }

    /// Shortest remaining idle budget among the finished turns that have no live background task.
    ///
    /// `None` means no reaped turn has finished, so there is nothing to wait for.
    fn next_idle_wait(&self, idle: Duration) -> Option<Duration> {
        self.turns
            .lock_or_recover()
            .values()
            .filter(|runtime| !runtime.has_live_background_tasks())
            .filter_map(|runtime| runtime.monitor.idle_wait(idle))
            .min()
    }

    /// Removes `turn_id` only while it still maps to `runtime`.
    fn remove_if_same(
        &self,
        turn_id: &str,
        runtime: &Arc<TurnRuntime>,
    ) -> Option<Arc<TurnRuntime>> {
        let mut turns = self.turns.lock_or_recover();
        if !turns
            .get(turn_id)
            .is_some_and(|current| Arc::ptr_eq(current, runtime))
        {
            return None;
        }
        turns.remove(turn_id)
    }
}

/// How the adapter locates its CLI executable.
enum ProgramSource {
    /// Explicit program supplied to the adapter; resolved by the OS on every spawn.
    Explicit(PathBuf),
    /// Program name discovered on `PATH` for each use, so a symlink-based upgrade is observed
    /// without restarting the host.
    Discovered(&'static str),
}

/// Drives a locally installed `claude` CLI through its bidirectional `stream-json` protocol.
pub struct ClaudeCliAdapter {
    program: ProgramSource,
    extra_args: Vec<String>,
    env: Vec<(String, String)>,
    watchdog: WatchdogTimeouts,
    idle_reap: Duration,
    turns: Arc<TurnTable>,
    /// Sequence of this instance's outbound `stop_task` control requests, so each id is unique per
    /// session and can be told apart from the CLI's own ids.
    stop_requests: Arc<AtomicU64>,
    /// Model context-window limits reported by `result` frames, keyed by
    /// `(provider session id, model id)`.
    context_windows: Arc<Mutex<HashMap<(String, String), u64>>>,
}

impl Default for ClaudeCliAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeCliAdapter {
    /// Resolves `claude` on `PATH` for each use.
    pub fn new() -> Self {
        Self {
            program: ProgramSource::Discovered("claude"),
            extra_args: Vec::new(),
            env: Vec::new(),
            watchdog: WatchdogTimeouts::default(),
            idle_reap: process::DEFAULT_IDLE_REAP,
            turns: Arc::new(TurnTable::default()),
            stop_requests: Arc::new(AtomicU64::new(0)),
            context_windows: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Uses an explicit program and argument prefix instead of the `PATH` lookup.
    pub fn with_command(program: impl Into<String>, extra_args: Vec<String>) -> Self {
        Self {
            program: ProgramSource::Explicit(PathBuf::from(program.into())),
            extra_args,
            env: Vec::new(),
            watchdog: WatchdogTimeouts::default(),
            idle_reap: process::DEFAULT_IDLE_REAP,
            turns: Arc::new(TurnTable::default()),
            stop_requests: Arc::new(AtomicU64::new(0)),
            context_windows: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Adds an environment variable that is applied to the child only.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Overlays the host proxy environment on every Claude child.
    pub fn with_proxy_env(mut self, proxy_env: &braid_core::proxy::ProxyEnv) -> Self {
        self.env.extend(proxy_env.entries().iter().cloned());
        self
    }

    /// Overrides the silence budget of the default streaming stage only.
    pub fn with_streaming_timeout(mut self, timeout: Duration) -> Self {
        self.watchdog.streaming = timeout;
        self
    }

    /// Overrides the stage-aware silence budgets as `(streaming, reasoning, tool_running)`.
    pub fn with_watchdog_timeouts(
        mut self,
        streaming: Duration,
        reasoning: Duration,
        tool_running: Duration,
    ) -> Self {
        self.watchdog = WatchdogTimeouts {
            streaming,
            reasoning,
            tool_running,
        };
        self
    }

    /// Overrides how long a completed child may stay idle before the reaper terminates it.
    pub fn with_idle_reap_secs(mut self, timeout: Duration) -> Self {
        self.idle_reap = timeout;
        self
    }

    /// Terminates completed children that have been idle for longer than the configured budget.
    ///
    /// The pass waits out the remaining budget of children that already finished, then terminates
    /// them together. Active turns are never touched, and an explicit
    /// [`ProviderAdapter::close_session`] keeps terminating its session immediately instead of
    /// waiting for this budget.
    pub async fn reap_idle_once(&self) {
        loop {
            let Some(wait) = self.turns.next_idle_wait(self.idle_reap) else {
                return;
            };
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
                continue;
            }
            for runtime in self.turns.take_idle(self.idle_reap) {
                runtime.process.terminate().await;
            }
            return;
        }
    }

    /// Loads the live model catalog from the installed CLI's control protocol.
    ///
    /// Discovery uses `--bare` so user hooks and plugins stay out of the exchange, and the child is
    /// terminated on success, failure or timeout. Any failure is reported as `None` so the caller
    /// can fall back to the neutral descriptor.
    async fn discover_models(&self) -> Option<Vec<ModelDescriptor>> {
        let program = self.program().ok()?;
        let mut args = self.extra_args.clone();
        args.extend(DISCOVERY_ARGS.iter().map(|arg| (*arg).to_owned()));
        let (process, io) =
            ManagedProcess::spawn(&program, &args, &std::env::temp_dir(), &self.env).ok()?;
        process::spawn_stderr_drain(io.stderr, "claude", None);
        let mut stdin = io.stdin;
        let mut stdout = io.stdout;
        let outcome = tokio::time::timeout(
            DISCOVERY_TIMEOUT,
            discover_through_control(&mut stdin, &mut stdout),
        )
        .await;
        process.terminate().await;
        match outcome {
            Ok(Ok(models)) if !models.is_empty() => Some(models),
            _ => None,
        }
    }

    fn resolved_program(&self) -> Option<PathBuf> {
        match &self.program {
            ProgramSource::Explicit(program) => Some(program.clone()),
            ProgramSource::Discovered(name) => executable::find_executable(name),
        }
    }

    fn program(&self) -> Result<String, AdapterError> {
        self.resolved_program()
            .map(|program| program.to_string_lossy().into_owned())
            .ok_or_else(|| AdapterError::Spawn("`claude` was not found on PATH".to_owned()))
    }

    fn probe_args(&self, tail: &[&str]) -> Vec<String> {
        let mut args = self.extra_args.clone();
        args.extend(tail.iter().map(|arg| (*arg).to_owned()));
        args
    }

    fn turn_args(&self, ctx: &TurnContext) -> Vec<String> {
        let mut args = self.extra_args.clone();
        args.extend(BASE_ARGS.iter().map(|arg| (*arg).to_owned()));
        if let Some(session) = ctx.provider_session_id.as_deref() {
            args.push("--resume".to_owned());
            args.push(session.to_owned());
        }
        // The selected model is always forwarded verbatim, including the CLI's own default, so the
        // child never silently falls back to a different model than the one the user picked.
        args.push("--model".to_owned());
        args.push(ctx.model.clone());
        if let Some(effort) = ctx
            .reasoning_effort
            .as_deref()
            .filter(|effort| !effort.is_empty())
        {
            args.push("--effort".to_owned());
            args.push(effort.to_owned());
        }
        // Partial frames are the only source of live text and thinking, so they are requested on
        // every turn; the final `assistant` message is then deduplicated against them.
        args.push("--include-partial-messages".to_owned());
        // The host instruction travels as an appended system prompt flag on every turn, including
        // `--resume`, because each CLI invocation rebuilds its system prompt; the stream-json user
        // frame and its attachment blocks stay untouched.
        if let Some(instruction) = ctx
            .session_instructions
            .as_deref()
            .filter(|instruction| !instruction.is_empty())
        {
            args.push("--append-system-prompt".to_owned());
            args.push(instruction.to_owned());
        }
        push_permission_args(&mut args, ctx.permission_mode, ctx.interaction_mode);
        // No hook registration flags are appended: provider hooks are provider-owned interception
        // callbacks, while host observation hooks stay host-side.
        args
    }
}

/// Appends the permission flags for one interaction/permission pair.
///
/// Supervised turns use `manual`, which turns every tool into a permission prompt, plus `host`
/// prompts so each request arrives as a `control_request` on the `stdio` permission-prompt tool
/// instead of being pre-approved by host settings. Auto-accept-edit turns use `acceptEdits`, which
/// admits edit tools while keeping every other tool behind the same host prompt. Auto turns use the
/// CLI's own `auto` policy without host prompts or dangerous flags. Full access skips the
/// permission system entirely. Plan mode keeps the plan-only gate and grants a bypass only through
/// `--allow-dangerously-skip-permissions`, which still prompts before taking effect. An
/// unrecognized permission value counts as supervised so a newer peer never silently bypasses
/// approvals.
fn push_permission_args(
    args: &mut Vec<String>,
    permission: PermissionMode,
    interaction: InteractionMode,
) {
    if interaction == InteractionMode::Plan {
        args.push("--permission-mode".to_owned());
        args.push("plan".to_owned());
        if permission != PermissionMode::FullAccess {
            push_host_prompts(args);
        } else {
            args.push("--allow-dangerously-skip-permissions".to_owned());
        }
        return;
    }
    match permission {
        PermissionMode::AutoAcceptEdits => {
            args.push("--permission-mode".to_owned());
            args.push("acceptEdits".to_owned());
            push_host_prompts(args);
        }
        PermissionMode::Auto => {
            args.push("--permission-mode".to_owned());
            args.push("auto".to_owned());
        }
        PermissionMode::FullAccess => args.push("--dangerously-skip-permissions".to_owned()),
        _ => {
            args.push("--permission-mode".to_owned());
            args.push("manual".to_owned());
            push_host_prompts(args);
        }
    }
}

/// Routes provider permission requests to the host over the `stdio` prompt tool.
fn push_host_prompts(args: &mut Vec<String>) {
    args.push("--permission-prompts".to_owned());
    args.push("host".to_owned());
}

/// One model row reported by `list_models`, before the effective settings are read.
struct ModelRow {
    value: String,
    resolved: String,
    display_name: String,
    efforts: Vec<String>,
}

/// Reads the model catalog and each distinct model's effective effort over the control channel.
///
/// `list_models` returns every alias the CLI accepts, so rows are collapsed on the model they
/// resolve to and the alias naming that model's family wins. `set_model` plus `get_settings` are
/// how the CLI reports the effort it actually applies; the settings payload also carries user
/// configuration and credentials, so only `applied.model` and `applied.effort` are read from it
/// and never logged. The user's initially applied model is ordered first so default-model
/// selection follows that configuration.
async fn discover_through_control(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
) -> Result<Vec<ModelDescriptor>, AdapterError> {
    let default_id = "braid-models-default";
    process::write_frame(
        stdin,
        &protocol::control_request(default_id, json!({ "subtype": "get_settings" })),
    )
    .await?;
    let applied_model = protocol::await_control_response(stdout, default_id)
        .await
        .ok()
        .and_then(|settings| {
            settings
                .pointer("/applied/model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(str::to_owned)
        });
    let list_id = "braid-models-list";
    process::write_frame(
        stdin,
        &protocol::control_request(list_id, json!({ "subtype": "list_models" })),
    )
    .await?;
    let listed = protocol::await_control_response(stdout, list_id).await?;
    let Some(entries) = listed.get("models").and_then(Value::as_array) else {
        return Err(AdapterError::Protocol(
            "list_models response carried no models array".to_owned(),
        ));
    };

    let mut groups: Vec<(String, Vec<ModelRow>)> = Vec::new();
    for row in entries.iter().filter_map(model_row) {
        match groups
            .iter_mut()
            .find(|(resolved, _)| *resolved == row.resolved)
        {
            Some((_, group)) => group.push(row),
            None => groups.push((row.resolved.clone(), vec![row])),
        }
    }

    let mut models = Vec::with_capacity(groups.len());
    for (index, (resolved, mut group)) in groups.into_iter().enumerate() {
        let family = model_family(&resolved);
        let winner = match group.iter().position(|row| row.value == family) {
            Some(position) => group.remove(position),
            None => group.remove(0),
        };

        let model_id = format!("braid-models-set-{index}");
        process::write_frame(
            stdin,
            &protocol::control_request(
                &model_id,
                json!({ "subtype": "set_model", "model": winner.value }),
            ),
        )
        .await?;
        protocol::await_control_response(stdout, &model_id).await?;

        let settings_id = format!("braid-models-settings-{index}");
        process::write_frame(
            stdin,
            &protocol::control_request(settings_id.as_str(), json!({ "subtype": "get_settings" })),
        )
        .await?;
        let default_reasoning_effort = protocol::await_control_response(stdout, &settings_id)
            .await
            .ok()
            .and_then(|settings| {
                settings
                    .pointer("/applied/effort")
                    .and_then(Value::as_str)
                    .filter(|effort| winner.efforts.iter().any(|level| level == effort))
                    .map(str::to_owned)
            });

        let label = model_label(&resolved, &winner.display_name);
        models.push(ModelDescriptor {
            model_id: resolved,
            display_name: label,
            reasoning_efforts: winner.efforts,
            default_reasoning_effort,
        });
    }
    if let Some(default_model) = applied_model
        && let Some(index) = models
            .iter()
            .position(|model| model.model_id == default_model)
        && index > 0
    {
        let model = models.remove(index);
        models.insert(0, model);
    }
    Ok(models)
}

/// Maps one catalog row, skipping disabled rows and rows without a model value.
fn model_row(entry: &Value) -> Option<ModelRow> {
    if entry.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let value = entry
        .get("value")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_owned();
    let resolved = entry
        .get("resolvedModel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|resolved| !resolved.is_empty())
        .unwrap_or(value.as_str())
        .to_owned();
    let display_name = entry
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(resolved.as_str())
        .to_owned();
    let efforts = entry
        .get("supportedEffortLevels")
        .and_then(Value::as_array)
        .map(|levels| {
            levels
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|level| !level.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(ModelRow {
        value,
        resolved,
        display_name,
        efforts,
    })
}

/// Family segment of a resolved model id, e.g. `claude-sonnet-5-5` -> `sonnet`.
fn model_family(resolved: &str) -> &str {
    resolved
        .strip_prefix("claude-")
        .unwrap_or(resolved)
        .split('-')
        .next()
        .unwrap_or_default()
}

/// Builds the picker label for a resolved model id and the alias display name.
///
/// A resolved id such as `claude-sonnet-5-5` labels as `Sonnet 5.5`, so the picker shows the
/// version the CLI actually resolves an alias to while the descriptor keeps the resolved id for
/// dispatch. An id with no parseable family-and-version shape keeps the CLI display name, and a
/// display name that already spells out the parsed version is preserved verbatim rather than
/// gaining a duplicate version suffix.
fn model_label(resolved: &str, display_name: &str) -> String {
    let Some((family, version)) = model_family_and_version(resolved) else {
        return display_name.to_owned();
    };
    if display_name.contains(&version) {
        return display_name.to_owned();
    }
    format!("{family} {version}")
}

/// Splits a resolved model id into its capitalized family name and dotted version.
///
/// The family is the first segment after the `claude-` prefix and the version is the one or two
/// numeric segments that follow it. An empty or non-alphabetic family, including a legacy id whose
/// leading segment is itself numeric, yields no version at all.
fn model_family_and_version(resolved: &str) -> Option<(String, String)> {
    let mut segments = resolved
        .strip_prefix("claude-")
        .unwrap_or(resolved)
        .split('-');
    let family = segments
        .next()
        .filter(|family| !family.is_empty() && family.chars().all(|c| c.is_ascii_alphabetic()))?;
    let digits: Vec<&str> = segments
        .take_while(|segment| !segment.is_empty() && segment.chars().all(|c| c.is_ascii_digit()))
        .take(2)
        .collect();
    if digits.is_empty() {
        return None;
    }
    let mut chars = family.chars();
    let head = chars.next()?.to_ascii_uppercase();
    let family = std::iter::once(head).chain(chars).collect::<String>();
    Some((family, digits.join(".")))
}

/// Neutral descriptor used when the installed CLI cannot report its own catalog.
fn default_models() -> Vec<ModelDescriptor> {
    vec![ModelDescriptor {
        model_id: "default".to_owned(),
        display_name: "Claude (default)".to_owned(),
        reasoning_efforts: vec![
            "low".to_owned(),
            "medium".to_owned(),
            "high".to_owned(),
            "xhigh".to_owned(),
            "max".to_owned(),
        ],
        default_reasoning_effort: None,
    }]
}

#[async_trait]
impl ProviderAdapter for ClaudeCliAdapter {
    fn provider_id(&self) -> &'static str {
        "claude"
    }

    fn placeholder_model_id(&self) -> Option<&'static str> {
        Some("default")
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_active_steering: true,
            supports_queued_messages: true,
            supports_interrupt_restart: true,
            supports_active_approval: true,
            supports_reasoning_effort: true,
            supports_plan_mode: true,
            supports_session_resume: true,
            supports_agent_extensions: true,
            supports_subagent_events: true,
            permission_modes: vec![
                PermissionMode::Supervised,
                PermissionMode::AutoAcceptEdits,
                PermissionMode::Auto,
                PermissionMode::FullAccess,
            ],
            ..ProviderCapabilities::default()
        }
    }

    async fn probe_health(&self) -> ProviderHealth {
        let Some(program) = self.resolved_program() else {
            return ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some("`claude` was not found on PATH".to_owned()),
            };
        };
        let program = program.to_string_lossy().into_owned();
        let Some(version) =
            executable::probe_version(&program, &self.probe_args(&["--version"]), &self.env).await
        else {
            return ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some(format!("`{program}` did not report a version")),
            };
        };
        match executable::probe_login(&program, &self.probe_args(&["auth", "status"]), &self.env)
            .await
        {
            Some(true) => ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some(version),
            },
            Some(false) => ProviderHealth {
                status: ProviderHealthStatus::Unauthenticated,
                detail: Some(format!("{version} (not logged in)")),
            },
            None => ProviderHealth {
                status: ProviderHealthStatus::Error,
                detail: Some(format!("{version} (login status unknown)")),
            },
        }
    }

    /// Exposes the live local catalog, falling back to one neutral descriptor when discovery fails.
    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        Ok(self.discover_models().await.unwrap_or_else(default_models))
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        // A resumed provider session is still owned by the previous child process, which holds
        // its rollout/writer lock until it exits; release it before starting a new process.
        for stale in self.turns.take_session(ctx.provider_session_id.as_deref()) {
            stale.process.terminate().await;
        }

        let program = self.program()?;
        let mut binding = BrowserMcpBinding {
            provider: "claude".to_owned(),
            actor: "claude".to_owned(),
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
        browser_mcp::apply_env_restrictions(&mut binding, &ctx.env);
        let browser_access = if ctx.lightweight {
            None
        } else {
            browser_mcp::resolve_access(&binding).await
        };
        let restricted = !ctx.lightweight
            && (binding.restricted_browser_only
                || browser_access
                    .as_ref()
                    .is_some_and(|access| access.restricted_browser_only));
        if restricted && browser_access.is_none() {
            return Err(AdapterError::Spawn(
                "restricted browser subagent requires a valid single-session browser token"
                    .to_owned(),
            ));
        }
        let mut args = self.turn_args(&ctx);
        if restricted {
            args.extend(browser_mcp::claude_subagent_args());
        } else if browser_access.is_some() {
            args.extend(browser_mcp::claude_native_web_tools_disabled_args());
        }
        let mut browser_env = Vec::new();
        let mut config_cleanup = None;
        if let Some(access) = browser_access.as_ref() {
            let command = browser_mcp::resolve_braid_command();
            let config = browser_mcp::claude_mcp_config_json(&command, access);
            match browser_mcp::write_private_config_file(&config) {
                Ok(path) => {
                    args.push("--mcp-config".to_owned());
                    args.push(path.to_string_lossy().into_owned());
                    config_cleanup = Some(path);
                }
                Err(error) => {
                    tracing::warn!(%error, "writing the Claude MCP config failed");
                }
            }
            browser_env = browser_mcp::stdio_env(access);
        }
        // Encode attachments before spawning so an unreadable blob never leaves an orphan child.
        let content = protocol::user_content(&ctx.provider_user_text(), &ctx.resolved_attachments)?;
        // Session-scoped variables are merged over the adapter defaults and applied to the child
        // only, so two sessions can hold distinct provider state without touching the host env.
        let mut env = self.env.clone();
        env.extend(ctx.env.iter().cloned());
        env.extend(browser_env);
        let (process, io) = match ManagedProcess::spawn(&program, &args, &ctx.cwd, &env) {
            Ok(spawned) => spawned,
            Err(error) => {
                if let Some(path) = config_cleanup {
                    let _ = tokio::fs::remove_file(path).await;
                }
                return Err(error);
            }
        };
        if let Some(path) = config_cleanup {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let _ = tokio::fs::remove_file(path).await;
            });
        }
        let monitor = Arc::new(ActivityMonitor::new());
        process::spawn_stderr_drain(
            io.stderr,
            "claude",
            Some(StderrAuthProbe {
                tx: tx.clone(),
                process: process.clone(),
                monitor: monitor.clone(),
            }),
        );

        let mut stdin = io.stdin;
        let mut stdout = io.stdout;
        let session = ctx.provider_session_id.clone();
        process::write_frame(
            &mut stdin,
            &protocol::user_frame_with_content(content, session.as_deref()),
        )
        .await?;

        let runtime = Arc::new(TurnRuntime {
            process: process.clone(),
            stdin: AsyncMutex::new(stdin),
            session: Mutex::new(session.clone()),
            pending: Mutex::new(HashMap::new()),
            pending_requests: Mutex::new(HashMap::new()),
            monitor: monitor.clone(),
            streamed_text: Mutex::new(String::new()),
            streamed_message_id: Mutex::new(None),
            streamed_reasoning: Mutex::new(String::new()),
            children: Mutex::new(HashMap::new()),
            shell_tasks: Mutex::new(ShellTasks::default()),
            replaying_notification: AtomicBool::new(false),
            model: Some(ctx.model.clone()).filter(|model| !model.is_empty()),
            context_used: Mutex::new(None),
            context_windows: self.context_windows.clone(),
        });

        let reader_runtime = runtime.clone();
        let reader_tx = tx.clone();
        self.turns.insert(ctx.turn_id.clone(), runtime.clone());
        tokio::spawn(async move {
            loop {
                if monitor.is_cancelled() {
                    break;
                }
                let line = match process::read_line(&mut stdout).await {
                    Ok(Some(line)) => line,
                    Ok(None) | Err(_) => break,
                };
                if line.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                monitor.touch();
                if handle_frame(&reader_runtime, &frame, &reader_tx).await {
                    break;
                }
            }
            process::fail_on_closed_stream(&monitor, &reader_runtime.process, &reader_tx, "claude")
                .await;
        });
        process::spawn_streaming_watchdog(
            runtime.monitor.clone(),
            runtime.process.clone(),
            self.watchdog,
            tx,
            "claude",
            None,
        );

        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: session,
        })
    }

    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        let session = runtime.session.lock_or_recover().clone();
        // A steer is a second user message, so it carries the same content blocks as a turn start:
        // images as base64 blocks and other files as local-path metadata.
        let content = protocol::user_content(&input.text, &input.resolved_attachments)?;
        runtime.monitor.touch();
        runtime
            .write(&protocol::user_frame_with_content(
                content,
                session.as_deref(),
            ))
            .await?;
        Ok(SteerAck { accepted: true })
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        let Some(runtime) = self.turns.remove(&handle.turn_id) else {
            return Ok(());
        };
        runtime.monitor.cancel();
        runtime.process.terminate().await;
        Ok(())
    }

    async fn generate_lightweight(
        &self,
        request: braid_core::ports::LightweightRequest,
    ) -> Result<String, AdapterError> {
        crate::lightweight::generate_via_turn(self, request).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        // A finished turn leaves its child running so the provider session keeps its writer lock
        // until the next resume; an explicit close must therefore terminate idle turns too.
        for runtime in self.turns.take_session(Some(session_id)) {
            runtime.monitor.cancel();
            runtime.process.terminate().await;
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

    /// Reap completed idle children on the adapter's configured `idle_process_reap_secs` budget.
    async fn reap_idle_processes(&self) {
        self.reap_idle_once().await;
    }

    /// Every task this adapter creates comes from a shell command tool call, and a running one can
    /// be stopped through the CLI's `stop_task` control request.
    fn can_cancel_background_task(&self, task: &BackgroundTaskSummary) -> bool {
        task.status == BackgroundTaskStatus::Running
    }

    /// Stops one running CLI shell task with a `stop_task` control request.
    ///
    /// The Braid task id is the launching `tool_use_id`, which is mapped to the CLI's own
    /// `task_id`. The reply is awaited with a bounded timeout so a silent CLI cannot leave the
    /// caller waiting; no `initialize` handshake is sent because this adapter never sends one.
    /// When the control request cannot be delivered, the CLI rejects it, the reply channel closes
    /// or the CLI stays silent, the task cannot be stopped through the control channel. If the CLI
    /// owns no sibling shell task, its process group is then terminated and its runtime forgotten;
    /// the cancellation succeeds because the mapped task is gone with that CLI. A CLI with another
    /// mapped shell task keeps the original control-request error instead of stranding siblings.
    async fn cancel_background_task(
        &self,
        handle: &TurnHandle,
        task_id: &str,
    ) -> Result<(), AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        let cli_task_id = runtime.cli_task_for_tool(task_id).ok_or_else(|| {
            AdapterError::Protocol(format!("no claude shell task mapped for {task_id}"))
        })?;
        let request_id = format!(
            "braid-stop-{}",
            self.stop_requests.fetch_add(1, Ordering::Relaxed) + 1
        );
        let response = runtime.register_request(request_id.clone());
        let request = protocol::control_request(
            &request_id,
            json!({ "subtype": "stop_task", "task_id": cli_task_id }),
        );
        let outcome = match runtime.write(&request).await {
            Err(error) => {
                runtime.forget_request(&request_id);
                Err(error)
            }
            Ok(()) => match tokio::time::timeout(CONTROL_REQUEST_TIMEOUT, response).await {
                Ok(Ok(Ok(_))) => Ok(()),
                Ok(Ok(Err(error))) => Err(error),
                Ok(Err(_)) => Err(AdapterError::Protocol(format!(
                    "claude closed before answering {request_id}"
                ))),
                Err(_) => {
                    runtime.forget_request(&request_id);
                    Err(AdapterError::Protocol(format!(
                        "claude did not answer {request_id} in time"
                    )))
                }
            },
        };
        match outcome {
            Ok(()) => Ok(()),
            Err(error) => {
                // Killing the CLI would also kill every sibling shell task it owns without a
                // terminal update for their rows, so preserve the original error in that case.
                if runtime.has_sibling_shell_task(&cli_task_id) {
                    return Err(error);
                }
                runtime.process.terminate().await;
                runtime.clear_shell_tasks();
                self.turns.remove_if_same(&handle.turn_id, &runtime);
                Ok(())
            }
        }
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        let removed = runtime.pending.lock_or_recover().remove(request_id);
        if removed.is_none() {
            return Err(AdapterError::Protocol(format!(
                "no pending approval {request_id}"
            )));
        }
        let allowed = matches!(
            decision.outcome,
            ApprovalOutcome::Approved | ApprovalOutcome::Answered
        );
        let response = protocol::control_response(request_id, allowed, decision.answer.as_deref());
        runtime.write(&response).await?;
        runtime.monitor.resume();
        Ok(())
    }

    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        let request = runtime
            .pending
            .lock_or_recover()
            .remove(request_id)
            .ok_or_else(|| AdapterError::Protocol(format!("no pending question {request_id}")))?;
        let input = request.get("input").cloned().unwrap_or(Value::Null);
        let questions = input
            .get("questions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let answers = protocol::question_answers(&questions, &answers);
        let response =
            protocol::question_control_response(request_id, Value::Array(questions), answers);
        let written = runtime.write(&response).await;
        runtime.monitor.resume();
        written
    }
}

async fn send(tx: &mpsc::Sender<NormalizedAgentEvent>, event: NormalizedAgentEvent) {
    let _ = tx.send(event).await;
}

/// Translates one incoming NDJSON frame, returning `true` when the reader must stop.
async fn handle_frame(
    runtime: &TurnRuntime,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) -> bool {
    let kind = frame
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // A message naming its launching `Task` tool belongs to that child run; it must never reach the
    // parent's own text, reasoning or tool stream.
    if let Some(parent_tool_use_id) = frame
        .get("parent_tool_use_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return handle_child_frame(runtime, parent_tool_use_id, frame, tx).await;
    }
    // A resumed CLI may replay a queued background-task notification as its own internal turn,
    // emitting an empty `result` before it starts the requested user turn. Drop that replay so the
    // empty result cannot seal the real turn as an empty answer.
    if runtime.replaying_notification() {
        if kind == "result" {
            runtime.end_notification_replay();
        }
        return false;
    }
    match kind {
        "system" => {
            match frame.get("subtype").and_then(Value::as_str) {
                Some("init") => {
                    let session_id = frame
                        .get("session_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    *runtime.session.lock_or_recover() = session_id.clone();
                    send(
                        tx,
                        NormalizedAgentEvent::TurnStarted {
                            provider_session_id: session_id,
                        },
                    )
                    .await;
                }
                Some("compact_boundary") => {
                    let metadata = frame.get("compact_metadata");
                    send(
                        tx,
                        NormalizedAgentEvent::ContextCompacted {
                            before_tokens: metadata
                                .and_then(|metadata| metadata.get("pre_tokens"))
                                .and_then(Value::as_u64),
                            after_tokens: metadata
                                .and_then(|metadata| metadata.get("post_tokens"))
                                .and_then(Value::as_u64),
                            failed: false,
                            reason: None,
                        },
                    )
                    .await;
                }
                Some("task_started") => handle_shell_task_started(runtime, frame, tx).await,
                Some("task_updated") => handle_shell_task_updated(runtime, frame, tx).await,
                Some("task_notification") => {
                    if is_replayed_shell_task_notification(runtime, frame) {
                        runtime.begin_notification_replay();
                    } else {
                        handle_shell_task_notification(runtime, frame, tx).await;
                    }
                }
                _ => {}
            }
            false
        }
        "stream_event" => {
            // Partial frames carry the live text and thinking of the current content block; only
            // the inner `content_block_delta` events are meaningful here.
            if let Some(message_id) = frame
                .pointer("/event/message/id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                *runtime.streamed_message_id.lock_or_recover() = Some(message_id.to_owned());
            }
            let delta = frame.pointer("/event/delta");
            // A turn streams several assistant messages whose content block indexes restart at
            // zero, so a segment id includes the message that carried the block.
            let message_id = runtime
                .streamed_message_id
                .lock_or_recover()
                .clone()
                .or_else(|| {
                    frame
                        .pointer("/event/message_id")
                        .or_else(|| frame.pointer("/message/id"))
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| "msg".to_owned());
            let segment_id = frame
                .pointer("/event/index")
                .and_then(Value::as_u64)
                .map(|index| format!("{message_id}:block:{index}"));
            match delta
                .and_then(|delta| delta.get("type"))
                .and_then(Value::as_str)
            {
                Some("text_delta") => {
                    if let Some(text) = delta
                        .and_then(|delta| delta.get("text"))
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        runtime.monitor.set_stage(ActivityStage::Streaming);
                        runtime.record_streamed(DeltaStream::Text, text);
                        send(
                            tx,
                            NormalizedAgentEvent::TextDelta {
                                text: text.to_owned(),
                                segment_id,
                            },
                        )
                        .await;
                    }
                }
                Some("thinking_delta") => {
                    if let Some(text) = delta
                        .and_then(|delta| delta.get("thinking"))
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                    {
                        runtime.monitor.set_stage(ActivityStage::Reasoning);
                        runtime.record_streamed(DeltaStream::Reasoning, text);
                        send(
                            tx,
                            NormalizedAgentEvent::ReasoningDelta {
                                text: text.to_owned(),
                                segment_id,
                            },
                        )
                        .await;
                    }
                }
                _ => {}
            }
            false
        }
        "assistant" => {
            // A main assistant frame reports the occupancy of the request that produced it; once
            // the session's window limit is cached the value publishes immediately.
            if let Some(used_tokens) = protocol::assistant_context_tokens(frame) {
                runtime.record_context_used(used_tokens);
                if let Some(window_tokens) = runtime.context_window() {
                    send(
                        tx,
                        NormalizedAgentEvent::ContextUsageUpdated {
                            used_tokens,
                            window_tokens,
                        },
                    )
                    .await;
                }
            }
            let msg_id = frame
                .pointer("/message/id")
                .and_then(Value::as_str)
                .unwrap_or("msg");
            if let Some(content) = frame.pointer("/message/content").and_then(Value::as_array) {
                for (index, part) in content.iter().enumerate() {
                    let segment_id = Some(format!("{msg_id}:{index}"));
                    match part.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = part
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|t| !t.is_empty())
                            {
                                runtime.monitor.set_stage(ActivityStage::Streaming);
                                if runtime.take_streamed(DeltaStream::Text, text) {
                                    continue;
                                }
                                send(
                                    tx,
                                    NormalizedAgentEvent::TextDelta {
                                        text: text.to_owned(),
                                        segment_id,
                                    },
                                )
                                .await;
                            }
                        }
                        Some("thinking") => {
                            if let Some(text) = part
                                .get("thinking")
                                .and_then(Value::as_str)
                                .filter(|t| !t.is_empty())
                            {
                                runtime.monitor.set_stage(ActivityStage::Reasoning);
                                if runtime.take_streamed(DeltaStream::Reasoning, text) {
                                    continue;
                                }
                                send(
                                    tx,
                                    NormalizedAgentEvent::ReasoningDelta {
                                        text: text.to_owned(),
                                        segment_id,
                                    },
                                )
                                .await;
                            }
                        }
                        Some("tool_use") => {
                            runtime.monitor.set_stage(ActivityStage::ToolRunning);
                            let tool_call_id = part
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let name = part
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool")
                                .to_owned();
                            send(
                                tx,
                                NormalizedAgentEvent::ToolStarted {
                                    tool_call_id: tool_call_id.clone(),
                                    name,
                                    input: part.get("input").cloned().unwrap_or(Value::Null),
                                },
                            )
                            .await;
                            if let Some(launch) = task_launch(part)
                                && runtime.start_child(&launch.tool_call_id)
                            {
                                send(
                                    tx,
                                    NormalizedAgentEvent::SubagentStarted {
                                        subagent_id: launch.tool_call_id.clone(),
                                        parent_tool_call_id: Some(launch.tool_call_id),
                                        title: launch.title,
                                        prompt: launch.prompt,
                                        capabilities: claude_child_capabilities(),
                                    },
                                )
                                .await;
                            }
                        }
                        _ => {}
                    }
                }
            }
            false
        }
        "user" => {
            if let Some(content) = frame.pointer("/message/content").and_then(Value::as_array) {
                for part in content {
                    if part.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let failed = part
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let tool_use_id = part
                        .get("tool_use_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let preview = protocol::result_preview(part.get("content"));
                    send(
                        tx,
                        NormalizedAgentEvent::ToolCompleted {
                            tool_call_id: tool_use_id.clone(),
                            status: if failed {
                                ToolCallStatus::Failed
                            } else {
                                ToolCallStatus::Completed
                            },
                            output_preview: preview.clone(),
                            exit_code: part
                                .get("exit_code")
                                .and_then(Value::as_i64)
                                .and_then(|code| i32::try_from(code).ok()),
                            metadata: part.get("metadata").cloned().and_then(|value| {
                                serde_json::from_value::<ToolCallMetadata>(value).ok()
                            }),
                        },
                    )
                    .await;
                    if runtime.finish_child(&tool_use_id) {
                        send(
                            tx,
                            NormalizedAgentEvent::SubagentCompleted {
                                subagent_id: tool_use_id,
                                status: if failed {
                                    SubagentStatus::Failed
                                } else {
                                    SubagentStatus::Completed
                                },
                                result_preview: preview,
                                error_code: None,
                            },
                        )
                        .await;
                    }
                    runtime.monitor.set_stage(ActivityStage::Streaming);
                }
            }
            false
        }
        "control_request" => {
            let request_id = frame
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let request = frame.get("request").cloned().unwrap_or(Value::Null);
            let tool_name = request.get("tool_name").and_then(Value::as_str);
            // A clarifying question is delivered through the same control channel as a tool
            // permission, but its allow reply must carry the answered questions back to the SDK.
            let is_question = tool_name == Some("AskUserQuestion");
            let payload = if is_question {
                request.get("input").cloned().unwrap_or(Value::Null)
            } else {
                request.clone()
            };
            runtime.monitor.pause();
            runtime
                .pending
                .lock_or_recover()
                .insert(request_id.clone(), request.clone());
            send(
                tx,
                NormalizedAgentEvent::ApprovalRequested {
                    request_id,
                    kind: if is_question {
                        ApprovalKind::UserInputQuestion
                    } else {
                        ApprovalKind::ToolApproval
                    },
                    request: ApprovalRequest {
                        tool_name: tool_name.map(str::to_owned),
                        command: if is_question {
                            None
                        } else {
                            protocol::command_text(request.get("input"))
                        },
                        payload,
                    },
                },
            )
            .await;
            false
        }
        "control_response" => {
            // The CLI answers an outbound control request such as `stop_task` on the same stream;
            // every other request id belongs to a request this adapter never sent and is ignored.
            if let Some(response) = frame.get("response")
                && let Some(request_id) = response.get("request_id").and_then(Value::as_str)
            {
                let result = match response.get("subtype").and_then(Value::as_str) {
                    Some("success") => Ok(response.get("response").cloned().unwrap_or(Value::Null)),
                    _ => {
                        let detail = response
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("unspecified error");
                        Err(AdapterError::Protocol(format!(
                            "claude rejected control request {request_id}: {}",
                            sanitize_provider_message(detail)
                        )))
                    }
                };
                runtime.resolve_request(request_id, result);
            }
            false
        }
        "result" => {
            let subtype = frame
                .get("subtype")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if subtype == "success" {
                for subagent_id in runtime.finish_open_children() {
                    send(
                        tx,
                        NormalizedAgentEvent::SubagentCompleted {
                            subagent_id,
                            status: SubagentStatus::Completed,
                            result_preview: None,
                            error_code: None,
                        },
                    )
                    .await;
                }
                runtime.monitor.finish();
                // The result carries the model's window limit; the request's occupancy is the last
                // main assistant frame's, or the result's own usage when no assistant frame
                // reported one.
                let window = runtime.remember_context_window(frame).or_else(|| {
                    runtime.cached_context_window(
                        frame
                            .get("session_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    )
                });
                let used = runtime
                    .context_used()
                    .or_else(|| frame.get("usage").and_then(protocol::context_tokens));
                if let (Some(used_tokens), Some(window_tokens)) = (used, window) {
                    send(
                        tx,
                        NormalizedAgentEvent::ContextUsageUpdated {
                            used_tokens,
                            window_tokens,
                        },
                    )
                    .await;
                }
                send(
                    tx,
                    NormalizedAgentEvent::TurnCompleted {
                        usage: protocol::usage(frame.get("usage")),
                    },
                )
                .await;
                // The child is left running because the resumed provider session keeps its
                // rollout/writer lock until the process exits; the next turn on the same session
                // releases it before spawning its own process.
                return false;
            }
            for subagent_id in runtime.finish_open_children() {
                send(
                    tx,
                    NormalizedAgentEvent::SubagentCompleted {
                        subagent_id,
                        status: SubagentStatus::Failed,
                        result_preview: None,
                        error_code: Some(subtype.clone()),
                    },
                )
                .await;
            }
            let message = frame
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("claude reported an error")
                .to_owned();
            let auth_required = protocol::mentions_auth(&message);
            let message = sanitize_provider_message(&message);
            runtime.monitor.finish();
            if auth_required {
                send(tx, NormalizedAgentEvent::AuthRequired { message }).await;
            } else {
                send(
                    tx,
                    NormalizedAgentEvent::TurnFailed {
                        error_code: subtype,
                        message,
                    },
                )
                .await;
            }
            // A CLI that still owns a backgrounded shell task keeps running so the task can
            // reach its terminal frame and be cancelled after the turn failed.
            if runtime.has_live_background_tasks() {
                return false;
            }
            runtime.process.terminate().await;
            true
        }
        _ => false,
    }
}

/// The CLI task kind of a shell command; every other kind (notably `local_agent`) already streams
/// through the subagent events and is ignored here.
const SHELL_TASK_KIND: &str = "local_bash";

fn shell_task_kind(frame: &Value) -> Option<&str> {
    frame.get("task_type").and_then(Value::as_str)
}

fn non_empty_str<'a>(frame: &'a Value, key: &str) -> Option<&'a str> {
    frame
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// Publishes the lifecycle status of one backgrounded CLI shell task under its launching tool call
/// id, which is the Braid task id.
async fn send_shell_task_status(
    tx: &mpsc::Sender<NormalizedAgentEvent>,
    tool_use_id: &str,
    status: BackgroundTaskStatus,
) {
    send(
        tx,
        NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: tool_use_id.to_owned(),
            title: None,
            command: None,
            output_preview: None,
            status,
        },
    )
    .await;
}

/// Maps a `task_updated` patch status onto the shared task lifecycle.
fn shell_update_status(status: &str) -> Option<BackgroundTaskStatus> {
    match status {
        "pending" | "running" | "paused" => Some(BackgroundTaskStatus::Running),
        "completed" => Some(BackgroundTaskStatus::Completed),
        "failed" => Some(BackgroundTaskStatus::Failed),
        "killed" => Some(BackgroundTaskStatus::Cancelled),
        _ => None,
    }
}

/// Maps a `task_notification` status onto the shared task lifecycle.
fn shell_notification_status(status: &str) -> Option<BackgroundTaskStatus> {
    match status {
        "completed" => Some(BackgroundTaskStatus::Completed),
        "failed" => Some(BackgroundTaskStatus::Failed),
        "stopped" => Some(BackgroundTaskStatus::Cancelled),
        _ => None,
    }
}

/// Records a `system/task_started` shell task and starts its provider job lifecycle.
///
/// A backgrounded task emits a running update immediately: the shell keeps running after the Bash
/// tool call returns its launch confirmation, so the task row must stay open until the CLI reports
/// the terminal frame. A foreground shell is represented by its still-running tool call instead.
async fn handle_shell_task_started(
    runtime: &TurnRuntime,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    if shell_task_kind(frame) != Some(SHELL_TASK_KIND) {
        return;
    }
    let (Some(tool_use_id), Some(cli_task_id)) = (
        non_empty_str(frame, "tool_use_id"),
        non_empty_str(frame, "task_id"),
    ) else {
        return;
    };
    let backgrounded = frame
        .get("is_backgrounded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    runtime.start_shell_task(tool_use_id, cli_task_id, backgrounded);
    if backgrounded {
        send_shell_task_status(tx, tool_use_id, BackgroundTaskStatus::Running).await;
    }
}

/// Applies a `system/task_updated` patch to the correlated shell task.
async fn handle_shell_task_updated(
    runtime: &TurnRuntime,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    let kind = shell_task_kind(frame);
    if kind.is_some() && kind != Some(SHELL_TASK_KIND) {
        return;
    }
    let Some(cli_task_id) = non_empty_str(frame, "task_id") else {
        return;
    };
    let mapped = runtime.tool_for_cli_task(cli_task_id);
    // A frame without its own kind only counts for a task this turn already saw as a shell task.
    if kind.is_none() && mapped.is_none() {
        return;
    }
    let Some(tool_use_id) = non_empty_str(frame, "tool_use_id")
        .map(str::to_owned)
        .or(mapped)
    else {
        return;
    };
    let patch = frame.get("patch");
    let was_backgrounded = runtime.is_background_shell_task(&tool_use_id);
    if let Some(backgrounded) = patch
        .and_then(|patch| patch.get("is_backgrounded"))
        .and_then(Value::as_bool)
    {
        runtime.set_shell_task_backgrounded(&tool_use_id, backgrounded);
    }
    let Some(status) = patch
        .and_then(|patch| patch.get("status"))
        .and_then(Value::as_str)
        .and_then(shell_update_status)
    else {
        return;
    };
    let backgrounded = runtime.is_background_shell_task(&tool_use_id);
    let terminal = status != BackgroundTaskStatus::Running;
    if backgrounded || was_backgrounded {
        // A shell that just moved to the background keeps its task row alive from here on, which
        // is what the running update tells the core projection; a terminal patch still closes a
        // task that was backgrounded before the patch cleared the flag.
        send_shell_task_status(tx, &tool_use_id, status).await;
    }
    if terminal {
        // A terminal patch ends the task just like a notification does; dropping the correlation
        // keeps a later stop request from targeting a finished CLI task.
        runtime.finish_shell_task(cli_task_id);
    }
}

/// Whether a `task_notification` belongs to a task this turn runtime never launched, as happens
/// when a resumed CLI replays a queued notification from the previous process.
fn is_replayed_shell_task_notification(runtime: &TurnRuntime, frame: &Value) -> bool {
    let kind = shell_task_kind(frame);
    if kind.is_some() && kind != Some(SHELL_TASK_KIND) {
        return false;
    }
    let Some(cli_task_id) = non_empty_str(frame, "task_id") else {
        return false;
    };
    runtime.tool_for_cli_task(cli_task_id).is_none()
}

/// Applies a `system/task_notification` and drops the terminal task's correlation.
async fn handle_shell_task_notification(
    runtime: &TurnRuntime,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    let kind = shell_task_kind(frame);
    if kind.is_some() && kind != Some(SHELL_TASK_KIND) {
        return;
    }
    let Some(cli_task_id) = non_empty_str(frame, "task_id") else {
        return;
    };
    let Some(tool_use_id) = runtime.tool_for_cli_task(cli_task_id) else {
        return;
    };
    let backgrounded = runtime.is_background_shell_task(&tool_use_id);
    runtime.finish_shell_task(cli_task_id);
    let Some(status) = frame
        .get("status")
        .and_then(Value::as_str)
        .and_then(shell_notification_status)
    else {
        return;
    };
    if backgrounded {
        send_shell_task_status(tx, &tool_use_id, status).await;
    }
}

/// The launching `Task` tool call carried by an assistant `tool_use` block.
struct TaskLaunch {
    tool_call_id: String,
    title: String,
    prompt: String,
}

/// Reads a `Task` tool_use block as a child launch.
fn task_launch(part: &Value) -> Option<TaskLaunch> {
    if part.get("type").and_then(Value::as_str) != Some("tool_use") {
        return None;
    }
    let name = part
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())?;
    if !name.eq_ignore_ascii_case("task") {
        return None;
    }
    let tool_call_id = part
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())?
        .to_owned();
    let input = part.get("input");
    let prompt = input
        .and_then(|input| input.get("prompt"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let title = input
        .and_then(|input| input.get("description"))
        .and_then(Value::as_str)
        .filter(|title| !title.is_empty())
        .or_else(|| {
            input
                .and_then(|input| input.get("title"))
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty())
        })
        .unwrap_or(name)
        .to_owned();
    Some(TaskLaunch {
        tool_call_id,
        title,
        prompt,
    })
}

/// Projects one message of a known child run onto the parent stream.
async fn handle_child_frame(
    runtime: &TurnRuntime,
    child: &str,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) -> bool {
    if !runtime.is_child(child) {
        return false;
    }
    match frame
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "stream_event" => {
            let delta = frame.pointer("/event/delta");
            let item = match delta
                .and_then(|delta| delta.get("type"))
                .and_then(Value::as_str)
            {
                Some("thinking_delta") => delta
                    .and_then(|delta| delta.get("thinking"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(|text| (SubagentItemKind::Reasoning, text.to_owned())),
                Some("text_delta") => delta
                    .and_then(|delta| delta.get("text"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(|text| (SubagentItemKind::Message, text.to_owned())),
                _ => None,
            };
            if let Some((kind, text)) = item {
                runtime.record_child_streamed(child, kind, &text);
                send_child_item(tx, child, kind, text).await;
            }
        }
        "assistant" => {
            if let Some(content) = frame.pointer("/message/content").and_then(Value::as_array) {
                for part in content {
                    let item = match part.get("type").and_then(Value::as_str) {
                        Some("text") => part
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                            .map(|text| (SubagentItemKind::Message, text.to_owned())),
                        Some("thinking") => part
                            .get("thinking")
                            .and_then(Value::as_str)
                            .filter(|text| !text.is_empty())
                            .map(|text| (SubagentItemKind::Reasoning, text.to_owned())),
                        Some("tool_use") => {
                            let name = part
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|name| !name.is_empty())
                                .unwrap_or("tool");
                            let text = match part.get("input").filter(|input| !input.is_null()) {
                                Some(input) => format!("{name} {input}"),
                                None => name.to_owned(),
                            };
                            Some((SubagentItemKind::Tool, text))
                        }
                        _ => None,
                    };
                    if let Some((kind, text)) = item {
                        // A block already delivered as a partial delta is not emitted twice.
                        if runtime.take_child_streamed(child, kind, &text) {
                            continue;
                        }
                        send_child_item(tx, child, kind, text).await;
                    }
                }
            }
        }
        // A child tool result belongs to the child stream and never becomes a parent tool call.
        _ => {}
    }
    false
}

/// Publishes one bounded child item.
async fn send_child_item(
    tx: &mpsc::Sender<NormalizedAgentEvent>,
    child: &str,
    kind: SubagentItemKind,
    text: String,
) {
    let _ = tx
        .send(NormalizedAgentEvent::SubagentItem {
            subagent_id: child.to_owned(),
            kind,
            text,
            blob_sha256: None,
        })
        .await;
}

/// Capability bits a Claude `Task` child run supports.
fn claude_child_capabilities() -> SubagentCapabilities {
    SubagentCapabilities {
        native_child_events: true,
        steer: false,
        cancel: false,
        child_approval: false,
        session_fork: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_message::MAX_PROVIDER_MESSAGE_BYTES;

    #[test]
    fn neutral_claude_fallback_is_declared_as_the_placeholder() {
        let fallback = default_models();
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].model_id, "default");
        let adapter = ClaudeCliAdapter::new();
        assert_eq!(adapter.placeholder_model_id(), Some("default"));
    }

    #[test]
    fn provider_messages_are_redacted_and_bounded() {
        let token = "0123456789abcdef".repeat(4);
        let message = format!("auth failed with Bearer {token}");
        let sanitized = sanitize_provider_message(&message);
        assert!(!sanitized.contains(&token), "{sanitized}");
        assert!(sanitized.contains("[redacted]"), "{sanitized}");

        let long = "é".repeat(MAX_PROVIDER_MESSAGE_BYTES);
        let bounded = sanitize_provider_message(&long);
        assert!(bounded.len() <= MAX_PROVIDER_MESSAGE_BYTES);
        assert!(!bounded.is_empty());
    }
}
