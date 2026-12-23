//! Shared ACP v1 stdio client engine reused by both generic `AcpAdapter` and `AntigravityAdapter`.
//!
//! One engine owns process spawning, JSON-RPC handshake (`initialize`, `session/new`,
//! `session/resume`, `session/load`, `session/set_mode`, `session/set_config_option`,
//! `session/fork`, `session/close`), streaming frame normalisation, spec-compliant permission
//! responses, active steering and staged watchdog supervision.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_client_protocol::v1::schema::{
    CancelNotification, CloseSessionRequest, ForkSessionRequest, LoadSessionRequest,
    NewSessionRequest, PermissionOption, PromptRequest, ResumeSessionRequest,
    SessionConfigOptionCategory, SessionUpdate, SetSessionModeRequest,
    ToolCallStatus as AcpToolCallStatus,
};
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, SteerAck, SteerInput, TurnContext, TurnHandle,
    UserInputAnswers, WaitOutcome,
};
use braid_core::redaction::redact;
use braid_core::runtime::tool_activity;
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, PermissionMode,
    ToolCallCategory, ToolCallStatus, TurnWaitKind,
};
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{Mutex as AsyncMutex, mpsc};

use crate::acp::browser_mcp::{self, BrowserMcpBinding};
use crate::process::{
    self, ActivityMonitor, ActivityStage, ManagedProcess, StderrAuthProbe, WaitLease,
    WatchdogTimeouts,
};

use super::protocol::{self, ELICITATION_CREATE, REQUEST_PERMISSION, SESSION_UPDATE};

/// JSON-RPC id of the `initialize` request, always the first frame of an ACP connection.
const INITIALIZE_ID: u64 = 1;

/// Default absolute deadline for one provider-managed background wait.
const DEFAULT_BACKGROUND_WAIT_TIMEOUT: Duration = Duration::from_secs(3600);

/// Maximum number of references one bounded wait event carries.
const MAX_WAIT_REFERENCES: usize = 64;

/// Epoch milliseconds `duration` after now, used as a wait lease deadline on the wire.
fn epoch_ms_after(duration: Duration) -> i64 {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    now_ms.saturating_add(duration.as_millis() as i64)
}

/// Upper bound on short control-plane RPCs such as `session/fork`.
const CONTROL_RPC_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum UTF-8 byte length of a provider-supplied message emitted by this adapter.
const MAX_PROVIDER_MESSAGE_BYTES: usize = 4 * 1024;

/// Masks credentials and bounds the length of a provider-supplied message before it is emitted.
fn sanitize_provider_message(message: &str) -> String {
    let redacted = redact(message);
    if redacted.len() <= MAX_PROVIDER_MESSAGE_BYTES {
        return redacted;
    }
    let mut end = MAX_PROVIDER_MESSAGE_BYTES;
    while !redacted.is_char_boundary(end) {
        end -= 1;
    }
    redacted[..end].to_owned()
}

/// Per-turn launch parameters supplied by a concrete ACP-backed provider.
#[derive(Clone, Debug)]
pub(crate) struct AcpTurnLaunch {
    pub provider_id: &'static str,
    pub command: String,
    pub args: Vec<String>,
    pub supports_active_steering: bool,
    pub apply_session_config: bool,
    pub desired_model: Option<String>,
    pub desired_effort: Option<String>,
    /// Whether this provider can leave the ACP stream silent while waiting for provider-managed
    /// background work (a backgrounded command or an awaited subagent).
    pub waits_for_background_work: bool,
}

/// Which tracked tool call keeps the background wait alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackgroundToolKind {
    Command,
    SubagentLaunch,
}

/// Per-turn background-work state driving the suspended silence watchdog.
#[derive(Default)]
struct BackgroundWaitState {
    tools: HashMap<String, BackgroundToolKind>,
    awaiting_subagent: bool,
    subagent_message_id: Option<String>,
}

impl BackgroundWaitState {
    /// Provider-neutral wait projected from the tracked background work, if any is active.
    ///
    /// An awaited subagent launch takes priority over a running command when both are active.
    fn wait_snapshot(&self) -> Option<WaitSnapshot> {
        let awaiting = self.awaiting_subagent;
        let has_command = self
            .tools
            .values()
            .any(|kind| matches!(kind, BackgroundToolKind::Command));
        if !awaiting && !has_command {
            return None;
        }
        let mut references: Vec<String> = self.tools.keys().cloned().collect();
        if awaiting {
            references.push("invoke_subagent".to_owned());
        }
        references.sort();
        references.truncate(MAX_WAIT_REFERENCES);
        let (kind, summary) = if awaiting {
            (TurnWaitKind::AwaitedSubagent, "Waiting for subagent")
        } else {
            (
                TurnWaitKind::BackgroundCommand,
                "Waiting for background command",
            )
        };
        Some(WaitSnapshot {
            kind,
            summary,
            references,
        })
    }
}

/// Owned wait projection derived from one background-work state.
struct WaitSnapshot {
    kind: TurnWaitKind,
    summary: &'static str,
    references: Vec<String>,
}

/// One active wait published for an ACP turn.
struct ActiveWait {
    wait_id: String,
    kind: TurnWaitKind,
    summary: String,
    references: Vec<String>,
    deadline_at: i64,
}

/// Stored metadata for one pending permission prompt awaiting a human decision.
struct PendingPermission {
    raw_id: Value,
    options: Vec<PermissionOption>,
}

/// Stored metadata for one pending form elicitation awaiting a human answer.
struct PendingElicitation {
    raw_id: Value,
    params: Value,
}

/// Per-turn state shared by the reader task, watchdog and public adapter methods.
struct TurnRuntime {
    turn_id: String,
    /// Transport to the host, used to publish wait lifecycle events from any turn transition.
    tx: mpsc::Sender<NormalizedAgentEvent>,
    process: Arc<ManagedProcess>,
    stdin: AsyncMutex<ChildStdin>,
    session: Mutex<Option<String>>,
    pending: Mutex<HashMap<String, PendingPermission>>,
    pending_elicitations: Mutex<HashMap<String, PendingElicitation>>,
    monitor: Arc<ActivityMonitor>,
    permission_mode: PermissionMode,
    supports_active_steering: bool,
    supports_image: bool,
    supports_close: bool,
    /// Whether this provider tracks background work and suspends the silence watchdog for it.
    track_background_work: bool,
    background: Mutex<BackgroundWaitState>,
    /// Absolute deadline budget of one background wait.
    wait_timeout: Duration,
    /// Monotonic counter naming each wait this turn starts.
    wait_serial: AtomicU64,
    /// Active wait published for this turn, if the provider is waiting on background work.
    wait: Mutex<Option<ActiveWait>>,
    /// Latest in-flight `session/prompt` JSON-RPC id. Older ids answered early after a steer are
    /// treated as acceptance acknowledgements rather than turn completion.
    active_prompt_id: AtomicU64,
    next_request_id: AtomicU64,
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

    /// Mutates the background-work state and synchronizes the wait lease and wait events.
    ///
    /// The state lock is released before the lease or event work so no lock is held across it.
    async fn update_background(
        &self,
        update: impl FnOnce(&mut BackgroundWaitState) -> bool,
        ended: WaitOutcome,
    ) {
        if !self.track_background_work {
            return;
        }
        let (woke, snapshot) = {
            let mut state = self
                .background
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let woke = update(&mut state);
            (woke, state.wait_snapshot())
        };
        let ended = if woke { WaitOutcome::Woke } else { ended };
        self.sync_wait(snapshot, ended).await;
    }

    /// Publishes the wait snapshot or ends the active wait, keeping the watchdog lease in step.
    async fn sync_wait(&self, snapshot: Option<WaitSnapshot>, ended: WaitOutcome) {
        let Some(snapshot) = snapshot else {
            self.end_wait(ended).await;
            return;
        };
        let mut lease = None;
        let event = {
            let mut active = self
                .wait
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            match active.as_mut() {
                Some(wait) => {
                    if wait.kind == snapshot.kind
                        && wait.summary == snapshot.summary
                        && wait.references == snapshot.references
                    {
                        return;
                    }
                    wait.kind = snapshot.kind;
                    wait.summary = snapshot.summary.to_owned();
                    wait.references = snapshot.references.clone();
                    NormalizedAgentEvent::WaitUpdated {
                        wait_id: wait.wait_id.clone(),
                        kind: snapshot.kind,
                        summary: wait.summary.clone(),
                        references: wait.references.clone(),
                        deadline_at: wait.deadline_at,
                    }
                }
                None => {
                    let serial = self.wait_serial.fetch_add(1, Ordering::SeqCst) + 1;
                    let wait_id = format!("{}:wait:{serial}", self.turn_id);
                    let deadline = Instant::now() + self.wait_timeout;
                    let deadline_at = epoch_ms_after(self.wait_timeout);
                    let wait = ActiveWait {
                        wait_id: wait_id.clone(),
                        kind: snapshot.kind,
                        summary: snapshot.summary.to_owned(),
                        references: snapshot.references.clone(),
                        deadline_at,
                    };
                    let event = NormalizedAgentEvent::WaitStarted {
                        wait_id,
                        kind: snapshot.kind,
                        summary: snapshot.summary.to_owned(),
                        references: snapshot.references.clone(),
                        deadline_at,
                    };
                    *active = Some(wait);
                    lease = Some(WaitLease { deadline });
                    event
                }
            }
        };
        if let Some(lease) = lease {
            self.monitor.set_wait_lease(Some(lease));
        }
        send(&self.tx, event).await;
    }

    /// Clears the active wait, releases the watchdog lease and publishes its end.
    async fn end_wait(&self, outcome: WaitOutcome) {
        let active = self
            .wait
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(wait) = active {
            self.monitor.set_wait_lease(None);
            send(
                &self.tx,
                NormalizedAgentEvent::WaitEnded {
                    wait_id: wait.wait_id,
                    outcome,
                },
            )
            .await;
        }
    }
}

/// Normalizes a tool name for detached-subagent detection (strip separators, lowercase).
fn normalize_tool_name(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

/// Applies one non-empty assistant text or thought chunk to the awaited-subagent state.
///
/// The first chunk step after the launch is the acknowledgement and stays suspended; a different
/// message id starts a new model step, which is the wake and clears the wait.
async fn observe_background_chunk(runtime: &TurnRuntime, message_id: Option<&str>) {
    if !runtime.track_background_work {
        return;
    }
    let mut woke = false;
    let snapshot = {
        let mut state = runtime
            .background
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if state.awaiting_subagent
            && let Some(id) = message_id
        {
            match state.subagent_message_id.as_deref() {
                None => state.subagent_message_id = Some(id.to_owned()),
                Some(current) if current == id => {}
                Some(_) => {
                    state.awaiting_subagent = false;
                    state.subagent_message_id = None;
                    woke = true;
                }
            }
        }
        state.wait_snapshot()
    };
    let ended = if woke {
        WaitOutcome::Woke
    } else {
        WaitOutcome::Completed
    };
    runtime.sync_wait(snapshot, ended).await;
}

/// Live turns and remembered session working directories for one adapter instance.
#[derive(Default)]
struct TurnTable {
    turns: Mutex<HashMap<String, Arc<TurnRuntime>>>,
    session_cwds: Mutex<HashMap<String, PathBuf>>,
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

    fn remember_session_cwd(&self, session_id: &str, cwd: &Path) {
        self.session_cwds
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(session_id.to_owned(), cwd.to_path_buf());
    }

    fn session_cwd(&self, session_id: &str) -> Option<PathBuf> {
        self.session_cwds
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .get(session_id)
            .cloned()
    }

    fn forget_session_cwd(&self, session_id: &str) {
        self.session_cwds
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(session_id);
    }
}

/// Shared ACP v1 stdio client engine.
pub(crate) struct AcpClientEngine {
    watchdog: WatchdogTimeouts,
    background_wait_timeout: Duration,
    turns: Arc<TurnTable>,
}

impl AcpClientEngine {
    pub(crate) fn new() -> Self {
        Self {
            watchdog: WatchdogTimeouts::default(),
            background_wait_timeout: DEFAULT_BACKGROUND_WAIT_TIMEOUT,
            turns: Arc::new(TurnTable::default()),
        }
    }

    pub(crate) fn with_watchdog_timeouts(mut self, timeouts: WatchdogTimeouts) -> Self {
        self.watchdog = timeouts;
        self
    }

    /// Sets the absolute deadline budget of one provider-managed background wait.
    pub(crate) fn with_background_wait_timeout(mut self, timeout: Duration) -> Self {
        self.background_wait_timeout = timeout;
        self
    }

    /// Starts one ACP turn and wires its streaming reader and watchdog.
    pub(crate) async fn start_turn(
        &self,
        launch: AcpTurnLaunch,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        for stale in self.turns.take_session(ctx.provider_session_id.as_deref()) {
            stale.monitor.cancel();
            stale.end_wait(WaitOutcome::Cancelled).await;
            stale.process.terminate().await;
        }

        let mut browser_binding = BrowserMcpBinding {
            provider: launch.provider_id.to_owned(),
            actor: launch.provider_id.to_owned(),
            thread_id: Some(ctx.thread_id.clone()),
            turn_id: Some(ctx.turn_id.clone()),
            project_id: None,
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
        };
        browser_mcp::apply_env_restrictions(&mut browser_binding, &ctx.env);
        let browser_access = browser_mcp::resolve_access(&browser_binding).await;
        if browser_binding.restricted_browser_only && browser_access.is_none() {
            return Err(AdapterError::Spawn(
                "restricted browser subagent requires a valid single-session browser token"
                    .to_owned(),
            ));
        }
        let mut child_env = ctx.env.clone();
        if let Some(access) = browser_access.as_ref()
            && access.restricted_browser_only
        {
            child_env.extend(browser_mcp::stdio_env(access));
        }
        let (process, io) =
            ManagedProcess::spawn(&launch.command, &launch.args, &ctx.cwd, &child_env)?;
        let monitor = Arc::new(ActivityMonitor::new());
        process::spawn_stderr_drain(
            io.stderr,
            launch.provider_id,
            Some(StderrAuthProbe {
                tx: tx.clone(),
                process: process.clone(),
                monitor: monitor.clone(),
            }),
        );

        let mut stdin = io.stdin;
        let mut stdout = io.stdout;
        let mut next_id = INITIALIZE_ID;

        let init_result = match async {
            let init_req = protocol::build_initialize_request();
            let init_id = next_id;
            next_id += 1;
            process::write_frame(&mut stdin, &protocol::request_frame(init_id, &init_req)?).await?;
            expect_response(&mut stdout, init_id).await
        }
        .await
        {
            Ok(result) => result,
            Err(error) => {
                monitor.cancel();
                process.terminate().await;
                return Err(error);
            }
        };

        let init_parsed = protocol::parse_initialize_response(&init_result);
        let supports_resume = init_parsed.as_ref().is_some_and(|resp| {
            resp.agent_capabilities
                .session_capabilities
                .resume
                .is_some()
        });
        let supports_load = init_parsed
            .as_ref()
            .is_some_and(|resp| resp.agent_capabilities.load_session);
        let supports_image = init_parsed
            .as_ref()
            .is_some_and(|resp| resp.agent_capabilities.prompt_capabilities.image);
        let supports_close = init_parsed
            .as_ref()
            .is_some_and(|resp| resp.agent_capabilities.session_capabilities.close.is_some());
        let supports_mcp_http = init_parsed
            .as_ref()
            .is_some_and(|resp| resp.agent_capabilities.mcp_capabilities.http);
        let mcp_servers = browser_access
            .as_ref()
            .map(|access| {
                let command = browser_mcp::resolve_braid_command();
                if access.restricted_browser_only {
                    browser_mcp::acp_subagent_mcp_servers(&command, access, supports_mcp_http)
                } else {
                    browser_mcp::acp_mcp_servers(&command, access, supports_mcp_http)
                }
            })
            .unwrap_or_default();

        let (session, session_result) = match establish_session(
            &mut stdin,
            &mut stdout,
            &mut next_id,
            ctx.provider_session_id.as_deref(),
            &ctx.cwd,
            supports_resume,
            supports_load,
            &mcp_servers,
        )
        .await
        {
            Ok(pair) => pair,
            Err(error) => {
                monitor.cancel();
                process.terminate().await;
                return Err(error);
            }
        };

        self.turns.remember_session_cwd(&session, &ctx.cwd);

        if launch.apply_session_config
            && let Some(ref result) = session_result
            && let Err(error) = apply_session_configuration(
                &mut stdin,
                &mut stdout,
                &mut next_id,
                &session,
                result,
                &launch,
                &ctx,
            )
            .await
        {
            monitor.cancel();
            process.terminate().await;
            return Err(error);
        }

        send(
            &tx,
            NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some(session.clone()),
            },
        )
        .await;

        // The ACP prompt block persists in the session conversation, so the instruction is appended
        // only on a fresh provider session; a resumed session already carries it in history.
        let session_instructions = ctx
            .session_instructions
            .as_deref()
            .filter(|_| ctx.provider_session_id.is_none());
        let prompt_blocks = match protocol::build_prompt_blocks(
            &ctx.provider_user_text(),
            &ctx.resolved_attachments,
            supports_image,
            session_instructions,
        ) {
            Ok(blocks) => blocks,
            Err(error) => {
                monitor.cancel();
                process.terminate().await;
                return Err(error);
            }
        };

        let prompt_id = next_id;
        next_id += 1;
        let prompt = PromptRequest::new(session.clone(), prompt_blocks);
        if let Err(error) =
            process::write_frame(&mut stdin, &protocol::request_frame(prompt_id, &prompt)?).await
        {
            monitor.cancel();
            process.terminate().await;
            return Err(error);
        }

        let runtime = Arc::new(TurnRuntime {
            turn_id: ctx.turn_id.clone(),
            tx: tx.clone(),
            process: process.clone(),
            stdin: AsyncMutex::new(stdin),
            session: Mutex::new(Some(session.clone())),
            pending: Mutex::new(HashMap::new()),
            pending_elicitations: Mutex::new(HashMap::new()),
            monitor: monitor.clone(),
            permission_mode: ctx.permission_mode,
            supports_active_steering: launch.supports_active_steering,
            supports_image,
            supports_close,
            track_background_work: launch.waits_for_background_work,
            background: Mutex::new(BackgroundWaitState::default()),
            wait_timeout: self.background_wait_timeout,
            wait_serial: AtomicU64::new(0),
            wait: Mutex::new(None),
            active_prompt_id: AtomicU64::new(prompt_id),
            next_request_id: AtomicU64::new(next_id),
        });

        let reader_runtime = runtime.clone();
        let reader_tx = tx.clone();
        let reader_monitor = monitor.clone();
        let reader_turns = self.turns.clone();
        let reader_turn_id = ctx.turn_id.clone();
        let provider = launch.provider_id;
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
                if handle_frame(&reader_runtime, &frame, &reader_tx).await {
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
            if let Some(finished) = reader_turns.remove(&reader_turn_id) {
                finished.process.terminate().await;
            }
        });
        process::spawn_streaming_watchdog(monitor, process, self.watchdog, tx, launch.provider_id);

        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: Some(session),
        })
    }

    /// Injects a follow-up prompt into an active turn when the provider supports merged steering.
    pub(crate) async fn steer_turn(
        &self,
        provider_id: &'static str,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        if !runtime.supports_active_steering {
            return Err(AdapterError::Unsupported(format!(
                "{provider_id} does not support steering an ACP turn"
            )));
        }
        let session = runtime
            .session()
            .ok_or_else(|| AdapterError::Internal("ACP turn has no session id".to_owned()))?;
        let blocks = protocol::build_prompt_blocks(
            &input.text,
            &input.resolved_attachments,
            runtime.supports_image,
            None,
        )?;
        let new_id = runtime.next_request_id.fetch_add(1, Ordering::SeqCst);
        let previous_id = runtime.active_prompt_id.swap(new_id, Ordering::SeqCst);
        let prompt = PromptRequest::new(session, blocks);
        let frame = match protocol::request_frame(new_id, &prompt) {
            Ok(frame) => frame,
            Err(error) => {
                runtime
                    .active_prompt_id
                    .store(previous_id, Ordering::SeqCst);
                return Err(error);
            }
        };
        if let Err(error) = runtime.write(&frame).await {
            runtime
                .active_prompt_id
                .store(previous_id, Ordering::SeqCst);
            return Err(error);
        }
        runtime.monitor.touch();
        Ok(SteerAck { accepted: true })
    }

    /// Cancels an active turn by notifying the agent and terminating its process group.
    pub(crate) async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        let Some(runtime) = self.turns.remove(&handle.turn_id) else {
            return Ok(());
        };
        runtime.monitor.cancel();
        runtime.end_wait(WaitOutcome::Cancelled).await;
        if let Some(session) = runtime.session() {
            let notification = CancelNotification::new(session);
            if let Ok(frame) = protocol::notification_frame(&notification) {
                let _ = runtime.write(&frame).await;
            }
        }
        runtime.process.terminate().await;
        Ok(())
    }

    /// Answers a pending `session/request_permission` prompt with a spec-compliant ACP reply.
    pub(crate) async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        let pending = runtime
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(request_id)
            .ok_or_else(|| AdapterError::Protocol(format!("no pending approval {request_id}")))?;
        let option_id = protocol::select_permission_option_id(&pending.options, &decision);
        runtime
            .write(&protocol::permission_selected_reply(
                pending.raw_id,
                &option_id,
            ))
            .await?;
        runtime.monitor.resume();
        Ok(())
    }

    /// Answers a pending `elicitation/create` form prompt with the submitted question answers.
    pub(crate) async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        let pending = runtime
            .pending_elicitations
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(request_id)
            .ok_or_else(|| AdapterError::Protocol(format!("no pending question {request_id}")))?;
        let reply = json!({
            "jsonrpc": "2.0",
            "id": pending.raw_id,
            "result": protocol::elicitation_accept_result(&pending.params, &answers),
        });
        runtime.write(&reply).await?;
        runtime.monitor.resume();
        Ok(())
    }

    /// Forks an existing persisted ACP session using a short-lived control process.
    pub(crate) async fn fork_session(
        &self,
        provider_id: &'static str,
        command: &str,
        args: &[String],
        session_id: &str,
        env: &[(String, String)],
    ) -> Result<String, AdapterError> {
        let cwd = self
            .turns
            .session_cwd(session_id)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let (process, io) = ManagedProcess::spawn(command, args, &cwd, env)?;
        process::spawn_stderr_drain(io.stderr, provider_id, None);
        let mut stdin = io.stdin;
        let mut stdout = io.stdout;

        let outcome = tokio::time::timeout(CONTROL_RPC_TIMEOUT, async {
            let init_req = protocol::build_initialize_request();
            process::write_frame(
                &mut stdin,
                &protocol::request_frame(INITIALIZE_ID, &init_req)?,
            )
            .await?;
            let init_res = expect_response(&mut stdout, INITIALIZE_ID).await?;
            let supports_fork = protocol::parse_initialize_response(&init_res)
                .is_some_and(|resp| resp.agent_capabilities.session_capabilities.fork.is_some());
            if !supports_fork {
                return Err(AdapterError::Unsupported(format!(
                    "{provider_id} did not advertise session/fork capability"
                )));
            }
            let fork_req = ForkSessionRequest::new(session_id.to_owned(), cwd.clone());
            let fork_id = INITIALIZE_ID + 1;
            process::write_frame(&mut stdin, &protocol::request_frame(fork_id, &fork_req)?).await?;
            let fork_res = expect_response(&mut stdout, fork_id).await?;
            let forked = protocol::extract_session_id(&fork_res).ok_or_else(|| {
                AdapterError::Protocol("session/fork response carried no sessionId".to_owned())
            })?;
            Ok(forked)
        })
        .await;

        process.terminate().await;

        match outcome {
            Ok(Ok(forked)) => {
                self.turns.remember_session_cwd(&forked, &cwd);
                Ok(forked)
            }
            Ok(Err(error)) => Err(error),
            Err(_) => Err(AdapterError::Protocol(format!(
                "{provider_id} timed out during session/fork"
            ))),
        }
    }

    /// Closes any active turn bound to `session_id` and terminates its child process.
    pub(crate) async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        self.turns.forget_session_cwd(session_id);
        for runtime in self.turns.take_session(Some(session_id)) {
            runtime.monitor.cancel();
            runtime.end_wait(WaitOutcome::Cancelled).await;
            if runtime.supports_close {
                let close_id = runtime.next_request_id.fetch_add(1, Ordering::SeqCst);
                let close_req = CloseSessionRequest::new(session_id.to_owned());
                if let Ok(frame) = protocol::request_frame(close_id, &close_req) {
                    let _ = runtime.write(&frame).await;
                }
            }
            runtime.process.terminate().await;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
async fn establish_session(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    next_id: &mut u64,
    existing_session: Option<&str>,
    cwd: &Path,
    supports_resume: bool,
    supports_load: bool,
    mcp_servers: &[agent_client_protocol::v1::schema::McpServer],
) -> Result<(String, Option<Value>), AdapterError> {
    match existing_session {
        Some(existing) if supports_resume => {
            let id = *next_id;
            *next_id += 1;
            let req = ResumeSessionRequest::new(existing.to_owned(), cwd.to_path_buf());
            process::write_frame(stdin, &protocol::request_frame(id, &req)?).await?;
            let result = expect_response(stdout, id).await?;
            Ok((existing.to_owned(), Some(result)))
        }
        Some(existing) if supports_load => {
            let id = *next_id;
            *next_id += 1;
            let req = LoadSessionRequest::new(existing.to_owned(), cwd.to_path_buf());
            process::write_frame(stdin, &protocol::request_frame(id, &req)?).await?;
            let result = expect_response(stdout, id).await?;
            Ok((existing.to_owned(), Some(result)))
        }
        Some(existing) => Ok((existing.to_owned(), None)),
        None => {
            let id = *next_id;
            *next_id += 1;
            let req = NewSessionRequest::new(cwd.to_path_buf()).mcp_servers(mcp_servers.to_vec());
            process::write_frame(stdin, &protocol::request_frame(id, &req)?).await?;
            let result = expect_response(stdout, id).await?;
            let session_id = protocol::extract_session_id(&result).ok_or_else(|| {
                AdapterError::Protocol("session/new response carried no sessionId".to_owned())
            })?;
            Ok((session_id, Some(result)))
        }
    }
}

async fn apply_session_configuration(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    next_id: &mut u64,
    session_id: &str,
    session_result: &Value,
    launch: &AcpTurnLaunch,
    ctx: &TurnContext,
) -> Result<(), AdapterError> {
    let modes = protocol::parse_modes(session_result);
    if let Some(target_mode) =
        protocol::resolve_target_mode(modes.as_ref(), ctx.permission_mode, ctx.interaction_mode)
    {
        let id = *next_id;
        *next_id += 1;
        let req = SetSessionModeRequest::new(session_id.to_owned(), target_mode.clone());
        process::write_frame(stdin, &protocol::request_frame(id, &req)?).await?;
        match expect_response(stdout, id).await {
            Ok(_) => {}
            Err(error @ AdapterError::AuthRequired(_)) => return Err(error),
            Err(error) => {
                tracing::warn!(
                    provider = launch.provider_id,
                    mode = %target_mode,
                    %error,
                    "ACP session/set_mode failed; continuing with session mode"
                );
            }
        }
    }

    let mut config_options = protocol::parse_config_options(session_result).unwrap_or_default();
    if let Some(desired_model) = launch.desired_model.as_deref()
        && let Some(model_opt) = protocol::find_select_config_option(
            &config_options,
            SessionConfigOptionCategory::Model,
            "model",
        )
        && model_opt.current_value != desired_model
        && model_opt
            .allowed_values
            .iter()
            .any(|candidate| candidate == desired_model)
    {
        let id = *next_id;
        *next_id += 1;
        let frame = protocol::set_config_option_frame(id, session_id, &model_opt.id, desired_model);
        process::write_frame(stdin, &frame).await?;
        match expect_response(stdout, id).await {
            Ok(result) => {
                if let Some(updated) = protocol::parse_config_options(&result) {
                    config_options = updated;
                }
            }
            Err(error @ AdapterError::AuthRequired(_)) => return Err(error),
            Err(error) => {
                tracing::warn!(
                    provider = launch.provider_id,
                    model = %desired_model,
                    %error,
                    "ACP session/set_config_option(model) failed; continuing with default model"
                );
            }
        }
    }

    if let Some(desired_effort) = launch.desired_effort.as_deref()
        && let Some(effort_opt) = protocol::find_select_config_option(
            &config_options,
            SessionConfigOptionCategory::ThoughtLevel,
            "thought_level",
        )
        && effort_opt.current_value != desired_effort
        && effort_opt
            .allowed_values
            .iter()
            .any(|candidate| candidate == desired_effort)
    {
        let id = *next_id;
        *next_id += 1;
        let frame =
            protocol::set_config_option_frame(id, session_id, &effort_opt.id, desired_effort);
        process::write_frame(stdin, &frame).await?;
        match expect_response(stdout, id).await {
            Ok(_) => {}
            Err(error @ AdapterError::AuthRequired(_)) => return Err(error),
            Err(error) => {
                tracing::warn!(
                    provider = launch.provider_id,
                    effort = %desired_effort,
                    %error,
                    "ACP session/set_config_option(thought_level) failed; continuing"
                );
            }
        }
    }

    Ok(())
}

/// Reads frames until the response answering `id` arrives and returns its `result`.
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
            if protocol::is_auth_error(error) {
                return Err(AdapterError::AuthRequired(sanitize_provider_message(
                    message,
                )));
            }
            return Err(AdapterError::Protocol(sanitize_provider_message(&format!(
                "{message} (id {id})"
            ))));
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
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) -> bool {
    if let Some(method) = frame.get("method").and_then(Value::as_str) {
        match method {
            SESSION_UPDATE => {
                if let Some(update) = protocol::compaction_update(frame)
                    && runtime.session().as_deref() == Some(update.0.as_str())
                {
                    send(tx, update.1).await;
                    return false;
                }
                if let Some((session, update)) = protocol::session_update(frame)
                    && runtime.session().as_deref() == Some(session.as_str())
                {
                    apply_update(runtime, frame, &update, tx).await;
                }
            }
            REQUEST_PERMISSION => request_permission(runtime, frame, tx).await,
            ELICITATION_CREATE => request_elicitation(runtime, frame, tx).await,
            _ => unknown_request(runtime, frame).await,
        }
        return false;
    }

    if let Some(id) = frame.get("id").and_then(Value::as_u64) {
        if id == runtime.active_prompt_id.load(Ordering::SeqCst) {
            finish_prompt(runtime, frame, tx).await;
            return true;
        }
        tracing::debug!(
            id,
            active = runtime.active_prompt_id.load(Ordering::SeqCst),
            "ignored superseded ACP prompt acknowledgement after steering"
        );
    }
    false
}

/// Publishes a permission request and remembers both the agent's JSON-RPC id and offered options.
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
    let (tool_name, command, options) = protocol::extract_permission_request(&params);

    if runtime.permission_mode == PermissionMode::FullAccess {
        let decision = ApprovalDecision {
            outcome: ApprovalOutcome::Approved,
            ..Default::default()
        };
        let option_id = protocol::select_permission_option_id(&options, &decision);
        let reply = protocol::permission_selected_reply(raw_id, &option_id);
        if let Err(error) = runtime.write(&reply).await {
            tracing::debug!(%error, "failed to auto-allow an ACP permission request");
        }
        return;
    }

    runtime
        .pending
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(request_id.clone(), PendingPermission { raw_id, options });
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

/// Publishes a form elicitation as a structured question and remembers the agent's JSON-RPC id.
///
/// Unsupported modes and unrenderable forms are declined immediately so the agent can fall back
/// instead of waiting forever.
async fn request_elicitation(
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
    let Some(payload) = protocol::elicitation_payload(&params) else {
        decline_elicitation(runtime, raw_id, frame).await;
        return;
    };
    runtime
        .pending_elicitations
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(request_id.clone(), PendingElicitation { raw_id, params });
    runtime.monitor.pause();
    send(
        tx,
        NormalizedAgentEvent::ApprovalRequested {
            request_id,
            kind: ApprovalKind::UserInputQuestion,
            request: ApprovalRequest {
                tool_name: None,
                command: None,
                payload,
            },
        },
    )
    .await;
}

async fn decline_elicitation(runtime: &TurnRuntime, raw_id: Value, frame: &Value) {
    let mode = frame
        .pointer("/params/mode")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    tracing::debug!(mode, "declining an ACP elicitation this host cannot render");
    let reply = json!({
        "jsonrpc": "2.0",
        "id": raw_id,
        "result": { "action": "decline" },
    });
    if let Err(error) = runtime.write(&reply).await {
        tracing::debug!(%error, "failed to decline an ACP elicitation");
    }
}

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

async fn finish_prompt(
    runtime: &TurnRuntime,
    frame: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    if runtime.monitor.is_cancelled() {
        return;
    }
    let outcome = if frame.get("error").is_some() {
        WaitOutcome::Failed
    } else {
        WaitOutcome::Completed
    };
    runtime.end_wait(outcome).await;
    runtime.monitor.finish();
    match frame.get("error") {
        Some(error) => {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("agent reported a failed prompt")
                .to_owned();
            let auth_required = protocol::is_auth_error(error);
            let message = sanitize_provider_message(&message);
            if auth_required {
                send(tx, NormalizedAgentEvent::AuthRequired { message }).await;
            } else {
                send(
                    tx,
                    NormalizedAgentEvent::TurnFailed {
                        error_code: "provider_error".to_owned(),
                        message,
                    },
                )
                .await;
            }
        }
        None => {
            let usage = frame.get("result").and_then(protocol::extract_prompt_usage);
            send(tx, NormalizedAgentEvent::TurnCompleted { usage }).await;
        }
    }
}

async fn apply_update(
    runtime: &TurnRuntime,
    raw_frame: &Value,
    update: &SessionUpdate,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => {
            if let agent_client_protocol::v1::schema::ContentBlock::Text(text) = &chunk.content
                && !text.text.is_empty()
            {
                runtime.monitor.set_stage(ActivityStage::Streaming);
                observe_background_chunk(
                    runtime,
                    chunk
                        .message_id
                        .as_ref()
                        .map(|id| id.0.to_string())
                        .as_deref(),
                )
                .await;
                send(
                    tx,
                    NormalizedAgentEvent::TextDelta {
                        text: text.text.clone(),
                        segment_id: chunk.message_id.as_ref().map(|id| id.0.to_string()),
                    },
                )
                .await;
            }
        }
        SessionUpdate::AgentThoughtChunk(chunk) => {
            if let agent_client_protocol::v1::schema::ContentBlock::Text(text) = &chunk.content
                && !text.text.is_empty()
            {
                runtime.monitor.set_stage(ActivityStage::Reasoning);
                observe_background_chunk(
                    runtime,
                    chunk
                        .message_id
                        .as_ref()
                        .map(|id| id.0.to_string())
                        .as_deref(),
                )
                .await;
                send(
                    tx,
                    NormalizedAgentEvent::ReasoningDelta {
                        text: text.text.clone(),
                        segment_id: chunk.message_id.as_ref().map(|id| id.0.to_string()),
                    },
                )
                .await;
            }
        }
        SessionUpdate::ToolCall(call) => {
            runtime.monitor.set_stage(ActivityStage::ToolRunning);
            let input = protocol::extract_tool_call_input(raw_frame, call.raw_input.as_ref());
            let tool_call_id = call.tool_call_id.to_string();
            let name = call.name.clone().unwrap_or_else(|| call.title.clone());
            if runtime.track_background_work {
                let is_command =
                    tool_activity::classify(&name, &input).category == ToolCallCategory::Command;
                let is_subagent_launch = normalize_tool_name(&name) == "invokesubagent";
                let terminal_status = matches!(
                    call.status,
                    AcpToolCallStatus::Completed | AcpToolCallStatus::Failed
                );
                runtime
                    .update_background(
                        |state| {
                            let mut woke = false;
                            if state.awaiting_subagent && state.subagent_message_id.is_some() {
                                state.awaiting_subagent = false;
                                state.subagent_message_id = None;
                                woke = true;
                            }
                            if is_command && !terminal_status {
                                state
                                    .tools
                                    .insert(tool_call_id.clone(), BackgroundToolKind::Command);
                            }
                            if is_subagent_launch {
                                match call.status {
                                    AcpToolCallStatus::Completed => {
                                        state.awaiting_subagent = true;
                                        state.subagent_message_id = None;
                                    }
                                    AcpToolCallStatus::Failed => {}
                                    _ => {
                                        state.tools.insert(
                                            tool_call_id.clone(),
                                            BackgroundToolKind::SubagentLaunch,
                                        );
                                    }
                                }
                            }
                            woke
                        },
                        WaitOutcome::Completed,
                    )
                    .await;
            }
            send(
                tx,
                NormalizedAgentEvent::ToolStarted {
                    tool_call_id,
                    name,
                    input,
                },
            )
            .await;
        }
        SessionUpdate::ToolCallUpdate(update) => {
            runtime.monitor.set_stage(ActivityStage::ToolRunning);
            let tool_call_id = update.tool_call_id.to_string();
            let status = update.fields.status;
            runtime
                .update_background(
                    |state| {
                        let Some(kind) = state.tools.get(&tool_call_id).copied() else {
                            return false;
                        };
                        match kind {
                            BackgroundToolKind::Command => {
                                if matches!(
                                    status,
                                    Some(AcpToolCallStatus::Completed | AcpToolCallStatus::Failed)
                                ) {
                                    state.tools.remove(&tool_call_id);
                                }
                            }
                            BackgroundToolKind::SubagentLaunch => match status {
                                Some(AcpToolCallStatus::Completed) => {
                                    state.tools.remove(&tool_call_id);
                                    state.awaiting_subagent = true;
                                    state.subagent_message_id = None;
                                }
                                Some(AcpToolCallStatus::Failed) => {
                                    state.tools.remove(&tool_call_id);
                                }
                                _ => {}
                            },
                        }
                        false
                    },
                    WaitOutcome::Completed,
                )
                .await;
            let (preview, exit_code, metadata) = protocol::extract_tool_update_details(update);
            match update.fields.status {
                Some(AcpToolCallStatus::Completed) => {
                    send(
                        tx,
                        NormalizedAgentEvent::ToolCompleted {
                            tool_call_id,
                            status: ToolCallStatus::Completed,
                            output_preview: preview,
                            exit_code,
                            metadata,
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
                            exit_code,
                            metadata,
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
        SessionUpdate::SessionInfoUpdate(info) => {
            if let Some(title) = info.title.value() {
                let title = title.trim();
                if !title.is_empty() {
                    send(
                        tx,
                        NormalizedAgentEvent::TitleSuggested {
                            title: title.to_owned(),
                        },
                    )
                    .await;
                }
            }
        }
        SessionUpdate::UsageUpdate(_)
        | SessionUpdate::AvailableCommandsUpdate(_)
        | SessionUpdate::CurrentModeUpdate(_)
        | SessionUpdate::ConfigOptionUpdate(_) => {
            // Valid ACP session-state notifications; acknowledged without emitting noise.
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_messages_are_redacted_and_bounded() {
        let token = "0123456789abcdef".repeat(4);
        let message = format!("Authorization: Bearer {token}");
        let sanitized = sanitize_provider_message(&message);
        assert!(!sanitized.contains(&token), "{sanitized}");
        assert!(sanitized.contains("[redacted]"), "{sanitized}");

        let long = "é".repeat(MAX_PROVIDER_MESSAGE_BYTES);
        let bounded = sanitize_provider_message(&long);
        assert!(bounded.len() <= MAX_PROVIDER_MESSAGE_BYTES);
        assert!(!bounded.is_empty());
    }
}
