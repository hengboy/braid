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

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, SteerAck, SteerInput, TurnContext,
    TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, PermissionMode,
    SubagentCapabilities, SubagentItemKind, SubagentStatus, ToolCallMetadata, ToolCallStatus,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex as AsyncMutex, mpsc};

use crate::executable;
use crate::process::{self, ActivityMonitor, ManagedProcess, WatchdogTimeouts};

/// Bounded queue between callers and the task that owns the child's stdin.
const OUTBOUND_QUEUE: usize = 64;

/// Per-turn delivery state of one shared sidecar, keyed by Braid turn id.
///
/// The monitor travels with the sender because one sidecar serves several turns, so each turn owns
/// its own silence budget even though they share the process.
#[derive(Clone)]
struct TurnSink {
    tx: mpsc::Sender<NormalizedAgentEvent>,
    monitor: Arc<ActivityMonitor>,
    /// Wakes the turn's watchdog immediately once the turn ends or is cancelled.
    wake: Arc<tokio::sync::Notify>,
}

/// Per-turn event senders of one shared sidecar, keyed by Braid turn id.
type TurnSenders = Arc<Mutex<HashMap<String, TurnSink>>>;

/// A running sidecar and the turns it currently serves.
struct Sidecar {
    process: Arc<ManagedProcess>,
    outbound: mpsc::Sender<Value>,
    turns: TurnSenders,
}

impl Sidecar {
    /// Queues one request frame for the writer task.
    async fn send(&self, frame: Value) -> Result<(), AdapterError> {
        self.outbound.send(frame).await.map_err(|_| {
            AdapterError::Io("Claude SDK bridge sidecar is no longer accepting frames".to_owned())
        })
    }

    fn register(&self, turn_id: String, sink: TurnSink) {
        self.lock_turns().insert(turn_id, sink);
    }

    fn forget(&self, turn_id: &str) {
        self.lock_turns().remove(turn_id);
    }

    fn sink(&self, turn_id: &str) -> Option<TurnSink> {
        self.lock_turns().get(turn_id).cloned()
    }

    fn drop_turns(&self) {
        self.lock_turns().clear();
    }

    fn lock_turns(&self) -> std::sync::MutexGuard<'_, HashMap<String, TurnSink>> {
        self.turns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// Drives the optional Claude Agent SDK bridge sidecar.
pub struct ClaudeSdkBridgeAdapter {
    program: Option<PathBuf>,
    args: Vec<String>,
    bundled_cli: bool,
    claude_path: Option<PathBuf>,
    watchdog: WatchdogTimeouts,
    sidecar: AsyncMutex<Option<Arc<Sidecar>>>,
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
            sidecar: AsyncMutex::new(None),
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
            sidecar: AsyncMutex::new(None),
        }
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
        let (process, io) = ManagedProcess::spawn(&program, &self.args, &ctx.cwd, &[])?;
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

        let turns: TurnSenders = Arc::new(Mutex::new(HashMap::new()));
        let reader_turns = turns.clone();
        tokio::spawn(async move {
            let mut stdout = io.stdout;
            while let Ok(Some(line)) = process::read_line(&mut stdout).await {
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                dispatch(&reader_turns, &frame).await;
            }
            // A closed stdout means no turn can finish, so every registered monitor is finished and
            // its watchdog woken before the sinks are dropped. The woken watchdog returns, releases
            // its own sender and the interrupted turn observes a closed stream instead of waiting
            // out a budget that no further output can satisfy.
            let sinks: Vec<TurnSink> = reader_turns
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .drain()
                .map(|(_, sink)| sink)
                .collect();
            for sink in sinks {
                sink.monitor.finish();
                sink.wake.notify_one();
            }
        });

        let sidecar = Arc::new(Sidecar {
            process,
            outbound,
            turns,
        });
        *current = Some(sidecar.clone());
        Ok(sidecar)
    }

    /// Builds the `turn.start` parameters of one turn.
    ///
    /// Environment variables and the working directory stay per turn because the sidecar applies
    /// them to its own Claude query without touching its process environment. A bundled sidecar
    /// carries no `claude_path`, so it cannot be pointed at a host binary by accident.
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
            "prompt": ctx.user_message.text,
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
        params
    }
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
        if let Some(sink) = turns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&turn_id)
        {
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
        "turn.completed" => NormalizedAgentEvent::TurnCompleted { usage: None },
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

    let sink = turns
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&turn_id)
        .cloned();
    let Some(sink) = sink else {
        return;
    };
    match &event {
        NormalizedAgentEvent::ApprovalRequested { .. } => sink.monitor.pause(),
        _ if terminal => sink.monitor.finish(),
        _ => sink.monitor.touch(),
    }
    if sink.tx.send(event).await.is_err() {
        return;
    }
    if terminal {
        turns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(&turn_id);
        sink.wake.notify_one();
    }
}

/// Reads a string field from the notification params, falling back to the frame itself.
fn string_field<'a>(params: &'a Value, frame: &'a Value, key: &str) -> Option<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .or_else(|| frame.get(key).and_then(Value::as_str))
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
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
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

    /// Terminates the shared sidecar and releases every turn it still served.
    async fn close_session(&self, _session_id: &str) -> Result<(), AdapterError> {
        let sidecar = self.sidecar.lock().await.take();
        if let Some(sidecar) = sidecar {
            sidecar.drop_turns();
            sidecar.process.terminate().await;
        }
        Ok(())
    }
}
