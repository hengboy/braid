//! Generic adapter for any agent that speaks the Agent Client Protocol v1 over stdio.
//!
//! The adapter spawns `<command> <args...>` once per turn with the turn's working directory and
//! environment, initialises the connection, creates or reuses a session and sends one prompt. The
//! wire is newline-delimited JSON-RPC 2.0 whose payloads come from the pinned
//! `agent-client-protocol` v1 schema, and only the standard `session/*` methods are used, so an
//! agent that implements plain ACP works without provider-specific extensions.
//!
//! Streaming `session/update` notifications become text, reasoning and tool events,
//! `session/request_permission` becomes an approval request answered with the option the decision
//! maps to, and the prompt response ends the turn. Cancelling notifies the agent and then
//! terminates the child's whole process group, so late frames never turn into a synthetic
//! completion.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    CancelNotification, ContentBlock, InitializeRequest, NewSessionRequest, PromptRequest,
    SessionNotification, SessionUpdate, TextContent, ToolCallContent,
    ToolCallStatus as AcpToolCallStatus,
};
use agent_client_protocol::{JsonRpcMessage, JsonRpcNotification};
use async_trait::async_trait;
use braid_core::config::AcpAgentConfig;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, SteerAck, SteerInput, TurnContext,
    TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, PermissionMode,
    ToolCallStatus,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{Mutex as AsyncMutex, mpsc};

use crate::executable;
use crate::process::{
    self, ActivityMonitor, ActivityStage, ManagedProcess, StderrAuthProbe, WatchdogTimeouts,
};

/// JSON-RPC id of the `initialize` request, which is always the first frame of a turn.
const INITIALIZE_ID: u64 = 1;

/// Method names the adapter answers itself instead of streaming them as events.
const SESSION_UPDATE: &str = "session/update";
const REQUEST_PERMISSION: &str = "session/request_permission";
const ELICITATION_CREATE: &str = "elicitation/create";

/// Per-turn state shared by the reader, the watchdog and the public adapter calls.
struct TurnRuntime {
    process: Arc<ManagedProcess>,
    stdin: AsyncMutex<ChildStdin>,
    session: Mutex<Option<String>>,
    /// Raw JSON-RPC ids of pending permission requests, keyed by the string form handed out in
    /// [`NormalizedAgentEvent::ApprovalRequested`]; the reply must reuse the agent's own id.
    pending: Mutex<HashMap<String, Value>>,
    monitor: Arc<ActivityMonitor>,
    /// Permission mode of the turn; full access answers permission requests without a user event.
    permission_mode: PermissionMode,
}

impl TurnRuntime {
    async fn write(&self, frame: &Value) -> Result<(), AdapterError> {
        let mut stdin = self.stdin.lock().await;
        process::write_frame(&mut stdin, frame).await
    }

    fn session(&self) -> Option<String> {
        self.session
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }
}

/// Live turns of one adapter instance, keyed by Braid turn id.
#[derive(Default)]
struct TurnTable {
    turns: Mutex<HashMap<String, Arc<TurnRuntime>>>,
}

impl TurnTable {
    fn insert(&self, turn_id: String, runtime: Arc<TurnRuntime>) {
        self.turns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(turn_id, runtime);
    }

    fn get(&self, turn_id: &str) -> Option<Arc<TurnRuntime>> {
        self.turns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(turn_id)
            .cloned()
    }

    fn remove(&self, turn_id: &str) -> Option<Arc<TurnRuntime>> {
        self.turns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(turn_id)
    }

    /// Removes the turns bound to a provider session so their children can be released before a
    /// new process reuses that session.
    fn take_session(&self, session: Option<&str>) -> Vec<Arc<TurnRuntime>> {
        let Some(session) = session else {
            return Vec::new();
        };
        let mut turns = self
            .turns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let ids: Vec<String> = turns
            .iter()
            .filter(|(_, runtime)| runtime.session().as_deref() == Some(session))
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|turn_id| turns.remove(&turn_id))
            .collect()
    }
}

/// Drives one configured ACP v1 agent executable.
pub struct AcpAdapter {
    provider_id: &'static str,
    config: AcpAgentConfig,
    watchdog: WatchdogTimeouts,
    turns: Arc<TurnTable>,
}

impl AcpAdapter {
    /// Builds an adapter for the agent described by `config`.
    ///
    /// `provider_id` is the stable id the host registers this agent under; the configuration's
    /// `agent_id` only names the agent in model and health output.
    pub fn new(provider_id: &'static str, config: AcpAgentConfig) -> Self {
        Self {
            provider_id,
            config,
            watchdog: WatchdogTimeouts::default(),
            turns: Arc::new(TurnTable::default()),
        }
    }

    /// Overrides the per-turn staged silence budgets as `(streaming, reasoning, tool_running)`.
    ///
    /// The budgets guard one ACP child; expiry fails that turn and terminates its process group.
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

    /// Reports whether the configured command resolves to a file this host can launch.
    fn command_available(&self) -> bool {
        let command = Path::new(&self.config.command);
        if command.components().count() > 1 {
            command.is_file()
        } else {
            executable::find_executable(&self.config.command).is_some()
        }
    }
}

#[async_trait]
impl ProviderAdapter for AcpAdapter {
    fn provider_id(&self) -> &'static str {
        self.provider_id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_active_steering: false,
            supports_queued_messages: false,
            supports_interrupt_restart: false,
            supports_active_approval: true,
            supports_reasoning_effort: false,
            supports_plan_mode: false,
            supports_session_resume: true,
            permission_modes: vec![PermissionMode::Supervised, PermissionMode::FullAccess],
            ..ProviderCapabilities::default()
        }
    }

    async fn probe_health(&self) -> ProviderHealth {
        if self.command_available() {
            ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some(self.config.command.clone()),
            }
        } else {
            ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some(format!("`{}` was not found", self.config.command)),
            }
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        Ok(vec![ModelDescriptor {
            model_id: self.config.agent_id.clone(),
            display_name: self.config.agent_id.clone(),
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
        }])
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        for stale in self.turns.take_session(ctx.provider_session_id.as_deref()) {
            stale.monitor.cancel();
            stale.process.terminate().await;
        }

        let (process, io) =
            ManagedProcess::spawn(&self.config.command, &self.config.args, &ctx.cwd, &ctx.env)?;
        let monitor = Arc::new(ActivityMonitor::new());
        process::spawn_stderr_drain(
            io.stderr,
            self.provider_id,
            Some(StderrAuthProbe {
                tx: tx.clone(),
                process: process.clone(),
                monitor: monitor.clone(),
            }),
        );

        let mut stdin = io.stdin;
        let mut stdout = io.stdout;

        let initialize = InitializeRequest::new(ProtocolVersion::V1);
        process::write_frame(&mut stdin, &request_frame(INITIALIZE_ID, &initialize)?).await?;
        expect_response(&mut stdout, INITIALIZE_ID).await?;

        let session = match ctx.provider_session_id.clone() {
            Some(existing) => existing,
            None => {
                let request = NewSessionRequest::new(ctx.cwd.clone());
                let id = INITIALIZE_ID + 1;
                process::write_frame(&mut stdin, &request_frame(id, &request)?).await?;
                let result = expect_response(&mut stdout, id).await?;
                result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        AdapterError::Protocol(
                            "session/new response carried no sessionId".to_owned(),
                        )
                    })?
            }
        };

        send(
            &tx,
            NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some(session.clone()),
            },
        )
        .await;

        let prompt_id = INITIALIZE_ID + 2;
        let prompt = PromptRequest::new(
            session.clone(),
            vec![ContentBlock::Text(TextContent::new(
                ctx.user_message.text.clone(),
            ))],
        );
        process::write_frame(&mut stdin, &request_frame(prompt_id, &prompt)?).await?;

        let runtime = Arc::new(TurnRuntime {
            process: process.clone(),
            stdin: AsyncMutex::new(stdin),
            session: Mutex::new(Some(session.clone())),
            pending: Mutex::new(HashMap::new()),
            monitor: monitor.clone(),
            permission_mode: ctx.permission_mode,
        });

        let reader_runtime = runtime.clone();
        let reader_tx = tx.clone();
        let reader_monitor = monitor.clone();
        let provider = self.provider_id;
        self.turns.insert(ctx.turn_id.clone(), runtime.clone());
        tokio::spawn(async move {
            loop {
                if reader_monitor.is_cancelled() {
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
                reader_monitor.touch();
                if handle_frame(&reader_runtime, &frame, prompt_id, &reader_tx).await {
                    break;
                }
            }
            process::fail_on_closed_stream(
                &reader_monitor,
                &reader_runtime.process,
                &reader_tx,
                provider,
            )
            .await;
        });
        process::spawn_streaming_watchdog(monitor, process, self.watchdog, tx, self.provider_id);

        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: Some(session),
        })
    }

    async fn steer_turn(
        &self,
        _handle: &TurnHandle,
        _input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support steering an ACP turn",
            self.provider_id
        )))
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        let Some(runtime) = self.turns.remove(&handle.turn_id) else {
            return Ok(());
        };
        runtime.monitor.cancel();
        if let Some(session) = runtime.session() {
            let notification = CancelNotification::new(session);
            // A best-effort notification lets the agent stop its own work; the group termination
            // below is what actually releases the child and every process it started.
            if let Ok(frame) = notification_frame(&notification) {
                let _ = runtime.write(&frame).await;
            }
        }
        runtime.process.terminate().await;
        Ok(())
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
        let raw_id = runtime
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(request_id)
            .ok_or_else(|| AdapterError::Protocol(format!("no pending approval {request_id}")))?;
        let option = permission_option(&decision);
        runtime
            .write(&json!({
                "jsonrpc": "2.0",
                "id": raw_id,
                "result": { "optionId": option },
            }))
            .await?;
        runtime.monitor.resume();
        Ok(())
    }

    async fn respond_user_input(
        &self,
        _handle: &TurnHandle,
        _request_id: &str,
        _answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} has no structured user-input request",
            self.provider_id
        )))
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        for runtime in self.turns.take_session(Some(session_id)) {
            runtime.monitor.cancel();
            runtime.process.terminate().await;
        }
        Ok(())
    }
}

/// The ACP permission option a decision selects.
///
/// A decision carrying the string `always` as its modified input asks for a standing grant, so it
/// selects `allow_always`; every other approval allows the one call and every denial rejects it.
fn permission_option(decision: &ApprovalDecision) -> &'static str {
    match decision.outcome {
        ApprovalOutcome::Approved | ApprovalOutcome::Answered => {
            if decision.modified_input.as_ref() == Some(&Value::String("always".to_owned())) {
                "allow_always"
            } else {
                "allow_once"
            }
        }
        _ => "reject_once",
    }
}

/// Encodes a typed v1 request as a JSON-RPC 2.0 request frame.
fn request_frame<R: JsonRpcMessage>(id: u64, request: &R) -> Result<Value, AdapterError> {
    let message = encode(request)?;
    Ok(json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": message.0,
        "params": message.1,
    }))
}

/// Encodes a typed v1 notification as a JSON-RPC 2.0 notification frame.
fn notification_frame<N: JsonRpcNotification>(notification: &N) -> Result<Value, AdapterError> {
    let message = encode(notification)?;
    Ok(json!({
        "jsonrpc": "2.0",
        "method": message.0,
        "params": message.1,
    }))
}

/// Encodes one typed v1 message into its method name and params object.
fn encode<M: JsonRpcMessage>(message: &M) -> Result<(String, Value), AdapterError> {
    let method = message.method().to_owned();
    let untyped = message
        .to_untyped_message()
        .map_err(|error| AdapterError::Protocol(format!("could not encode {method}: {error}")))?;
    Ok((method, untyped.params))
}

/// Reads frames until the response answering `id` arrives and returns its `result`.
///
/// A response carrying `error` is reported as a protocol failure. Notifications that arrive before
/// the response carry no promise the caller asked for, so they are skipped.
async fn expect_response(
    stdout: &mut BufReader<ChildStdout>,
    id: u64,
) -> Result<Value, AdapterError> {
    loop {
        let Some(line) = process::read_line(stdout)
            .await
            .map_err(|error| AdapterError::Io(error.to_string()))?
        else {
            return Err(AdapterError::Protocol(
                "agent closed stdout before answering".to_owned(),
            ));
        };
        if line.is_empty() {
            continue;
        }
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if frame.get("id").and_then(Value::as_u64) != Some(id) {
            continue;
        }
        if let Some(error) = frame.get("error") {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("agent rejected the request");
            return Err(AdapterError::Protocol(format!("{message} (id {id})")));
        }
        return Ok(frame.get("result").cloned().unwrap_or(Value::Null));
    }
}

async fn send(tx: &mpsc::Sender<NormalizedAgentEvent>, event: NormalizedAgentEvent) {
    let _ = tx.send(event).await;
}

/// Translates one incoming frame, returning `true` when the reader must stop.
async fn handle_frame(
    runtime: &TurnRuntime,
    frame: &Value,
    prompt_id: u64,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) -> bool {
    if let Some(method) = frame.get("method").and_then(Value::as_str) {
        match method {
            SESSION_UPDATE => {
                if let Some(update) = compaction_update(frame)
                    && runtime.session().as_deref() == Some(update.0.as_str())
                {
                    send(tx, update.1).await;
                    return false;
                }
                if let Some((session, update)) = session_update(frame)
                    && runtime.session().as_deref() == Some(session.as_str())
                {
                    apply_update(runtime, &update, tx).await;
                }
            }
            REQUEST_PERMISSION => request_permission(runtime, frame, tx).await,
            ELICITATION_CREATE => decline_elicitation(runtime, frame).await,
            _ => unknown_request(runtime, frame).await,
        }
        return false;
    }
    if frame.get("id").and_then(Value::as_u64) == Some(prompt_id) {
        finish_prompt(runtime, frame, tx).await;
        return true;
    }
    false
}

/// Parses a provider compaction frame that the pinned ACP schema does not yet type.
///
/// `compaction_update` carries only the provider's own status and optional error text; token counts
/// are reported only when the frame includes them, so absent counts stay unknown instead of zero.
fn compaction_update(frame: &Value) -> Option<(String, NormalizedAgentEvent)> {
    let params = frame.get("params")?;
    let session = params.get("sessionId")?.as_str()?.to_owned();
    let update = params.get("update")?;
    if update.get("sessionUpdate").and_then(Value::as_str) != Some("compaction_update") {
        return None;
    }
    let failed = update.get("status").and_then(Value::as_str) == Some("failed");
    Some((
        session,
        NormalizedAgentEvent::ContextCompacted {
            before_tokens: update.get("beforeTokens").and_then(Value::as_u64),
            after_tokens: update.get("afterTokens").and_then(Value::as_u64),
            failed,
            reason: failed.then(|| {
                update
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("context compaction failed")
                    .to_owned()
            }),
        },
    ))
}

/// Parses a `session/update` notification into its session id and typed update.
fn session_update(frame: &Value) -> Option<(String, SessionUpdate)> {
    let params = frame.get("params")?;
    match SessionNotification::parse_message(SESSION_UPDATE, params) {
        Ok(notification) => Some((notification.session_id.to_string(), notification.update)),
        Err(error) => {
            tracing::debug!(%error, "ignored an unreadable ACP session update");
            None
        }
    }
}

/// Publishes a permission request and remembers the agent's own JSON-RPC id for the reply.
async fn request_permission(
    runtime: &TurnRuntime,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    let Some(raw_id) = frame.get("id").cloned() else {
        return;
    };
    let request_id = match &raw_id {
        Value::String(id) => id.clone(),
        other => other.to_string(),
    };
    let params = frame.get("params").cloned().unwrap_or(Value::Null);
    // Full access answers the agent itself: the allow option is written immediately and the
    // monitor keeps running, so no approval event reaches the user and the turn continues.
    if runtime.permission_mode == PermissionMode::FullAccess {
        let reply = json!({
            "jsonrpc": "2.0",
            "id": raw_id,
            "result": { "optionId": "allow_once" },
        });
        if let Err(error) = runtime.write(&reply).await {
            tracing::debug!(%error, "failed to auto-allow an ACP permission request");
        }
        return;
    }
    let tool_name = params
        .pointer("/toolCall/title")
        .and_then(Value::as_str)
        .or_else(|| params.get("toolCallId").and_then(Value::as_str))
        .map(str::to_owned);
    let command = params
        .pointer("/toolCall/rawInput/command")
        .and_then(Value::as_str)
        .map(str::to_owned);
    runtime
        .pending
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(request_id.clone(), raw_id);
    runtime.monitor.pause();
    send(
        tx,
        NormalizedAgentEvent::ApprovalRequested {
            request_id,
            kind: ApprovalKind::ToolApproval,
            request: ApprovalRequest {
                tool_name,
                command,
                payload: params,
            },
        },
    )
    .await;
}

/// Declines an elicitation the host does not advertise, so the agent's request never waits forever.
///
/// Braid's `initialize` advertises no elicitation capability, so a conforming agent never sends
/// one; this reply only keeps a non-conforming agent from hanging on an unanswered request.
async fn decline_elicitation(runtime: &TurnRuntime, frame: &Value) {
    let Some(raw_id) = frame.get("id").cloned() else {
        return;
    };
    let mode = frame
        .pointer("/params/mode")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    tracing::debug!(
        mode,
        "declining an ACP elicitation this host does not support"
    );
    let reply = json!({
        "jsonrpc": "2.0",
        "id": raw_id,
        "result": { "action": "decline" },
    });
    if let Err(error) = runtime.write(&reply).await {
        tracing::debug!(%error, "failed to decline an ACP elicitation");
    }
}

/// Answers one agent-initiated request this adapter does not implement with a JSON-RPC error.
///
/// A notification has no id and stays ignored; a request with an id must be answered or the agent
/// keeps waiting for a reply that never comes.
async fn unknown_request(runtime: &TurnRuntime, frame: &Value) {
    let (Some(raw_id), Some(method)) = (
        frame.get("id").cloned(),
        frame.get("method").and_then(Value::as_str),
    ) else {
        return;
    };
    let reply = json!({
        "jsonrpc": "2.0",
        "id": raw_id,
        "error": { "code": -32601, "message": format!("method not found: {method}") },
    });
    if let Err(error) = runtime.write(&reply).await {
        tracing::debug!(%error, %method, "failed to answer an unknown ACP request");
    }
}

/// Ends the turn with the prompt response, unless the turn was already cancelled.
async fn finish_prompt(
    runtime: &TurnRuntime,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    if runtime.monitor.is_cancelled() {
        return;
    }
    runtime.monitor.finish();
    match frame.get("error") {
        Some(error) => {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("agent reported a failed prompt")
                .to_owned();
            send(
                tx,
                NormalizedAgentEvent::TurnFailed {
                    error_code: "provider_error".to_owned(),
                    message,
                },
            )
            .await;
        }
        None => send(tx, NormalizedAgentEvent::TurnCompleted { usage: None }).await,
    }
}

/// Normalises one typed streaming update.
async fn apply_update(
    runtime: &TurnRuntime,
    update: &SessionUpdate,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            if let ContentBlock::Text(text) = &chunk.content
                && !text.text.is_empty()
            {
                runtime.monitor.set_stage(ActivityStage::Streaming);
                send(
                    tx,
                    NormalizedAgentEvent::TextDelta {
                        text: text.text.clone(),
                    },
                )
                .await;
            }
        }
        SessionUpdate::AgentThoughtChunk(chunk) => {
            if let ContentBlock::Text(text) = &chunk.content
                && !text.text.is_empty()
            {
                runtime.monitor.set_stage(ActivityStage::Reasoning);
                send(
                    tx,
                    NormalizedAgentEvent::ReasoningDelta {
                        text: text.text.clone(),
                    },
                )
                .await;
            }
        }
        SessionUpdate::ToolCall(call) => {
            runtime.monitor.set_stage(ActivityStage::ToolRunning);
            send(
                tx,
                NormalizedAgentEvent::ToolStarted {
                    tool_call_id: call.tool_call_id.to_string(),
                    name: call.name.clone().unwrap_or_else(|| call.title.clone()),
                    input: call.raw_input.clone().unwrap_or(Value::Null),
                },
            )
            .await;
        }
        SessionUpdate::ToolCallUpdate(update) => {
            runtime.monitor.set_stage(ActivityStage::ToolRunning);
            let tool_call_id = update.tool_call_id.to_string();
            let preview = update.fields.content.as_deref().and_then(tool_content_text);
            match update.fields.status {
                Some(AcpToolCallStatus::Completed) => {
                    send(
                        tx,
                        NormalizedAgentEvent::ToolCompleted {
                            tool_call_id,
                            status: ToolCallStatus::Completed,
                            output_preview: preview,
                            exit_code: None,
                            metadata: None,
                        },
                    )
                    .await;
                }
                Some(AcpToolCallStatus::Failed) => {
                    send(
                        tx,
                        NormalizedAgentEvent::ToolCompleted {
                            tool_call_id,
                            status: ToolCallStatus::Failed,
                            output_preview: preview,
                            exit_code: None,
                            metadata: None,
                        },
                    )
                    .await;
                }
                _ => {
                    if let Some(chunk) = preview {
                        send(
                            tx,
                            NormalizedAgentEvent::ToolOutput {
                                tool_call_id,
                                chunk,
                            },
                        )
                        .await;
                    }
                }
            }
        }
        _ => {}
    }
}

/// Concatenates the text carried by a tool call's content blocks.
fn tool_content_text(content: &[ToolCallContent]) -> Option<String> {
    let text: String = content
        .iter()
        .filter_map(|item| match item {
            ToolCallContent::Content(content) => match &content.content {
                ContentBlock::Text(text) => Some(text.text.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    (!text.is_empty()).then_some(text)
}
