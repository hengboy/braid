//! Native adapter for OpenAI Codex's `app-server` JSON-RPC 2.0 protocol.
//!
//! The adapter spawns `codex app-server`, performs the `initialize` and `thread/start` (or
//! `thread/resume`) handshake, then streams `turn/start` notifications into normalised events. A
//! per-turn runtime keeps the child's stdin, pending approval ids and activity monitor so steering,
//! approval responses and cancellation can reach the same process.
//!
//! The `app-server` protocol used here exposes no provider-hook configuration or observation
//! callback: spawn arguments carry only browser MCP configuration, and approvals stay in the
//! adapter's JSON-RPC approval path. Normalized notifications are the observation surface; no
//! provider hook is mapped into or configured through the host's observation-only `hooks.toml`.

use braid_core::sync::MutexRecovery;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::provider_message::sanitize_provider_message;
use async_trait::async_trait;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderSessionCleanup, SteerAck,
    SteerInput, TurnContext, TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalOutcome, ApprovalRequest, InteractionMode,
    PermissionMode, SubagentCapabilities, SubagentItemKind, SubagentStatus, ToolCallStatus,
    TurnUsage,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::process::{ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};

use crate::executable;
use crate::process::{
    self, ActivityMonitor, ActivityStage, ManagedProcess, StderrAuthProbe, WatchdogTimeouts,
};

use crate::acp::browser_mcp::{self, BrowserMcpBinding};
use crate::agent_session_cleanup;

use super::protocol;

/// Request id of the `initialize` handshake on a freshly spawned child.
const INIT_REQUEST_ID: u64 = 1;

/// Request id used for the one-shot request that follows an `initialize` handshake.
const ONESHOT_REQUEST_ID: u64 = 2;

/// How long a request the adapter awaits a reply for may stay unanswered.
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// Upper bound on `model/list` pages one discovery reads, so a hostile or buggy provider cannot
/// keep pagination running forever.
const MAX_MODEL_PAGES: usize = 64;

/// Model id of the neutral descriptor used when the CLI reports no model at all.
const DEFAULT_MODEL_ID: &str = "codex/default";

/// Terminal state of one provider-native child thread launched by a agent_team item.
#[derive(Default)]
struct ChildThreadState {
    completed: bool,
}

/// One pending approval together with the reply shape its provider request validates.
struct PendingApproval {
    raw_id: Value,
    family: protocol::ApprovalFamily,
    params: Value,
}

/// Per-turn state shared by the reader, watchdog and public adapter calls.
struct TurnRuntime {
    thread_id: String,
    process: Arc<ManagedProcess>,
    stdin: AsyncMutex<ChildStdin>,
    pending: Mutex<HashMap<String, Value>>,
    /// Ordered question ids of each pending `request_user_input`, keyed by request id.
    pending_questions: Mutex<HashMap<String, Vec<String>>>,
    /// Params of each pending form-mode MCP elicitation, keyed by request id.
    pending_elicitations: Mutex<HashMap<String, Value>>,
    /// Pending approvals with the reply family and payload each one validates, keyed by request id.
    pending_approvals: Mutex<HashMap<String, PendingApproval>>,
    /// Replies awaited by adapter-initiated requests, keyed by JSON-RPC id.
    awaited: Mutex<HashMap<u64, oneshot::Sender<Result<Value, AdapterError>>>>,
    monitor: Arc<ActivityMonitor>,
    next_id: AtomicU64,
    /// Child threads launched by agent_team items on this parent turn, keyed by thread id.
    children: Mutex<HashMap<String, ChildThreadState>>,
    /// Thread-wide token usage before the first observed request of this turn, inferred from the
    /// first `thread/tokenUsage/updated` frame.
    usage_baseline: Mutex<Option<TurnUsage>>,
    /// Latest per-turn usage derived from `thread/tokenUsage/updated`.
    last_usage: Mutex<Option<TurnUsage>>,
    /// Latest non-empty model context window reported by `thread/tokenUsage/updated`.
    context_window: Mutex<Option<u64>>,
}

impl TurnRuntime {
    async fn write(&self, frame: &Value) -> Result<(), AdapterError> {
        let mut stdin = self.stdin.lock().await;
        process::write_frame(&mut stdin, frame).await
    }

    fn next_request_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Registers the reply slot of request `id` before the request is written.
    fn await_reply(&self, id: u64) -> oneshot::Receiver<Result<Value, AdapterError>> {
        let (sender, receiver) = oneshot::channel();
        self.awaited.lock_or_recover().insert(id, sender);
        receiver
    }

    /// Forgets a reply slot whose request could not be written.
    fn abandon_reply(&self, id: u64) {
        self.awaited.lock_or_recover().remove(&id);
    }

    /// Delivers the reply of request `id` to its awaiting caller, if any.
    fn complete_reply(&self, id: u64, result: Result<Value, AdapterError>) {
        let Some(sender) = self.awaited.lock_or_recover().remove(&id) else {
            return;
        };
        let _ = sender.send(result);
    }

    /// Registers a child thread, reporting whether it is new.
    fn start_child(&self, thread_id: &str) -> bool {
        self.children
            .lock_or_recover()
            .insert(thread_id.to_owned(), ChildThreadState { completed: false })
            .is_none()
    }

    /// Whether a thread was launched as a child of this turn.
    fn is_child(&self, thread_id: &str) -> bool {
        self.children.lock_or_recover().contains_key(thread_id)
    }

    /// Marks one child thread completed, reporting whether this is its first terminal event.
    fn finish_child(&self, thread_id: &str) -> bool {
        let mut children = self.children.lock_or_recover();
        let Some(child) = children.get_mut(thread_id) else {
            return false;
        };
        if child.completed {
            return false;
        }
        child.completed = true;
        true
    }

    /// Records one cumulative `thread/tokenUsage/updated` frame and derives this turn's usage.
    ///
    /// The first frame of a turn infers the thread baseline as `total - last`, so a resumed thread
    /// reports only the tokens generated from this turn onward whether the server sends one frame
    /// per request or one cumulative frame at turn end.
    fn record_token_usage(&self, total: &TurnUsage, last: &TurnUsage) {
        let mut baseline = self.usage_baseline.lock_or_recover();
        let base = match baseline.as_ref() {
            Some(existing) if total.total_tokens >= existing.total_tokens => existing.clone(),
            _ => {
                let inferred = subtract_usage(total, last);
                *baseline = Some(inferred.clone());
                inferred
            }
        };
        let delta = subtract_usage(total, &base);
        *self.last_usage.lock_or_recover() = Some(delta);
    }

    /// Latest per-turn usage derived from token usage notifications.
    fn last_usage(&self) -> Option<TurnUsage> {
        self.last_usage.lock_or_recover().clone()
    }

    /// Records the model context window a notification reported, returning the latest known one.
    ///
    /// A frame without a usable window reuses the last non-empty value instead of dropping it.
    fn remember_context_window(&self, window: Option<u64>) -> Option<u64> {
        let mut cached = self.context_window.lock_or_recover();
        if let Some(window) = window {
            *cached = Some(window);
        }
        *cached
    }
}

/// Subtracts a baseline usage total from a cumulative one, saturating at zero per field.
fn subtract_usage(cumulative: &TurnUsage, baseline: &TurnUsage) -> TurnUsage {
    TurnUsage {
        input_tokens: cumulative
            .input_tokens
            .saturating_sub(baseline.input_tokens),
        output_tokens: cumulative
            .output_tokens
            .saturating_sub(baseline.output_tokens),
        total_tokens: cumulative
            .total_tokens
            .saturating_sub(baseline.total_tokens),
        cost_usd: None,
        generation_ms: None,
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
            .filter(|(_, runtime)| runtime.thread_id == session)
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|turn_id| turns.remove(&turn_id))
            .collect()
    }

    /// Removes the turns that finished at least `idle` ago so the idle reaper can release them.
    ///
    /// Active turns stay tracked because their monitor has not reached a terminal state.
    fn take_idle(&self, idle: Duration) -> Vec<Arc<TurnRuntime>> {
        let mut turns = self.turns.lock_or_recover();
        let ids: Vec<String> = turns
            .iter()
            .filter(|(_, runtime)| runtime.monitor.idle_wait(idle) == Some(Duration::ZERO))
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|turn_id| turns.remove(&turn_id))
            .collect()
    }

    /// Shortest remaining idle budget among the finished turns.
    ///
    /// `None` means no tracked turn has finished, so there is nothing to wait for.
    fn next_idle_wait(&self, idle: Duration) -> Option<Duration> {
        self.turns
            .lock_or_recover()
            .values()
            .filter_map(|runtime| runtime.monitor.idle_wait(idle))
            .min()
    }
}

/// Drives a locally installed `codex` binary through its `app-server` protocol.
pub struct CodexAdapter {
    program: Option<PathBuf>,
    extra_args: Vec<String>,
    env: Vec<(String, String)>,
    watchdog: WatchdogTimeouts,
    idle_reap: Duration,
    turns: Arc<TurnTable>,
}

impl Default for CodexAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexAdapter {
    /// Resolves `codex` on `PATH`.
    pub fn new() -> Self {
        Self {
            program: executable::find_executable("codex"),
            extra_args: Vec::new(),
            env: Vec::new(),
            watchdog: WatchdogTimeouts::default(),
            idle_reap: process::DEFAULT_IDLE_REAP,
            turns: Arc::new(TurnTable::default()),
        }
    }

    /// Uses an explicit program and argument prefix instead of the `PATH` lookup.
    ///
    /// The prefix precedes the protocol argument, which keeps test doubles and wrapper scripts
    /// addressable without special-casing them in the adapter.
    pub fn with_command(program: impl Into<String>, extra_args: Vec<String>) -> Self {
        Self {
            program: Some(PathBuf::from(program.into())),
            extra_args,
            env: Vec::new(),
            watchdog: WatchdogTimeouts::default(),
            idle_reap: process::DEFAULT_IDLE_REAP,
            turns: Arc::new(TurnTable::default()),
        }
    }

    /// Adds an environment variable that is applied to the child only.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Overlays the host proxy environment on every Codex child.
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

    /// Loads the live model catalog from the installed `app-server`'s `model/list` method.
    ///
    /// Discovery follows each non-empty `nextCursor` until the catalog ends. When no page yields a
    /// row, the CLI's active configuration supplies the single selectable model, and only a failed
    /// or empty configuration read falls back to the neutral sentinel. The local CLI is the catalog
    /// source, so the descriptors match what this installation and the user's `~/.codex/config.toml`
    /// expose. Discovery runs in the system temp directory so no project layer is attached, and the
    /// child is terminated on every path.
    async fn discover_models(&self) -> Option<Vec<ModelDescriptor>> {
        let AppServer {
            process,
            mut stdin,
            mut stdout,
            stderr,
        } = self
            .open_app_server(&std::env::temp_dir(), &[], &[])
            .await
            .ok()?;
        process::spawn_stderr_drain(stderr, "codex", None);
        let catalog = collect_catalog(&mut stdin, &mut stdout).await;
        let configured = read_configured_model(&mut stdin, &mut stdout).await;
        let models = merge_configured_model(catalog, configured);
        // The catalog and configuration replies are the only things this child was spawned for.
        process.terminate().await;
        Some(models)
    }

    fn program(&self) -> Result<String, AdapterError> {
        self.program
            .as_ref()
            .map(|program| program.to_string_lossy().into_owned())
            .ok_or_else(|| AdapterError::Spawn("`codex` was not found on PATH".to_owned()))
    }

    fn probe_args(&self, tail: &[&str]) -> Vec<String> {
        let mut args = self.extra_args.clone();
        args.extend(tail.iter().map(|arg| (*arg).to_owned()));
        args
    }

    /// Spawns `codex app-server` in `cwd` and completes the `initialize` handshake.
    ///
    /// Returns the managed child together with its protocol streams and stderr, so one-shot
    /// requests such as `thread/fork` and `thread/rollback` share the same startup path as a turn
    /// while each caller decides how to drain stderr. `config_args` carries only browser MCP
    /// configuration; no provider hook configuration is ever passed.
    async fn open_app_server(
        &self,
        cwd: &Path,
        extra_env: &[(String, String)],
        config_args: &[String],
    ) -> Result<AppServer, AdapterError> {
        let program = self.program()?;
        let mut args = self.extra_args.clone();
        args.extend(config_args.iter().cloned());
        args.push("app-server".to_owned());
        let mut env = self.env.clone();
        env.extend(extra_env.iter().cloned());
        let (process, io) = ManagedProcess::spawn(&program, &args, cwd, &env)?;

        let mut stdin = io.stdin;
        let mut stdout = io.stdout;
        let initialize = json!({
            "clientInfo": { "name": "braid", "version": env!("CARGO_PKG_VERSION") },
        });
        process::write_frame(
            &mut stdin,
            &protocol::request(INIT_REQUEST_ID, "initialize", initialize),
        )
        .await?;
        protocol::await_response(&mut stdout, INIT_REQUEST_ID).await?;
        Ok(AppServer {
            process,
            stdin,
            stdout,
            stderr: io.stderr,
        })
    }
}

/// Protocol streams of an initialised `app-server` child.
struct AppServer {
    process: Arc<ManagedProcess>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: ChildStderr,
}

/// Writes one request to an initialised child and returns its response result.
async fn exchange_request(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<tokio::process::ChildStdout>,
    method: &str,
    params: Value,
) -> Result<Value, AdapterError> {
    process::write_frame(
        stdin,
        &protocol::request(ONESHOT_REQUEST_ID, method, params),
    )
    .await?;
    protocol::await_response(stdout, ONESHOT_REQUEST_ID).await
}

/// Reads every `model/list` page, stopping on an absent, repeated or over-budget cursor.
///
/// Rows keep the provider's order and each `model_id` appears once, so a page that repeats an
/// earlier row never duplicates a selectable model.
async fn collect_catalog(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
) -> Vec<ModelDescriptor> {
    let mut models = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_cursors = HashSet::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_MODEL_PAGES {
        let params = match cursor.as_deref() {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        let Ok(result) = exchange_request(stdin, stdout, "model/list", params).await else {
            break;
        };
        for descriptor in protocol::model_catalog(&result) {
            if seen_ids.insert(descriptor.model_id.clone()) {
                models.push(descriptor);
            }
        }
        match protocol::next_cursor(&result) {
            Some(next) if seen_cursors.insert(next.clone()) => cursor = Some(next),
            _ => break,
        }
    }
    models
}

/// Reads the CLI's configured model, including its configured reasoning effort.
async fn read_configured_model(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
) -> Option<ModelDescriptor> {
    exchange_request(stdin, stdout, "config/read", json!({}))
        .await
        .ok()
        .and_then(|result| protocol::configured_model(&result))
}

/// Orders the configured default model first so every default-model consumer respects it.
///
/// A catalog match keeps its display name and supported efforts while adopting the configured
/// default effort; a configured model the catalog omitted is still prepended as a selectable row.
/// With no configured model the catalog is returned unchanged, or the neutral sentinel stands in
/// when neither source produced a model.
fn merge_configured_model(
    catalog: Vec<ModelDescriptor>,
    configured: Option<ModelDescriptor>,
) -> Vec<ModelDescriptor> {
    let Some(configured) = configured else {
        return if catalog.is_empty() {
            neutral_models()
        } else {
            catalog
        };
    };
    if catalog.is_empty() {
        return vec![configured];
    }
    let mut models = catalog;
    if let Some(index) = models
        .iter()
        .position(|model| model.model_id == configured.model_id)
    {
        let mut matched = models.remove(index);
        if configured.default_reasoning_effort.is_some() {
            matched.default_reasoning_effort = configured.default_reasoning_effort;
        }
        models.insert(0, matched);
    } else {
        models.insert(0, configured);
    }
    models
}

/// The neutral descriptor used when neither the catalog nor the CLI configuration names a model.
fn neutral_models() -> Vec<ModelDescriptor> {
    vec![ModelDescriptor {
        model_id: DEFAULT_MODEL_ID.to_owned(),
        display_name: "Codex (default)".to_owned(),
        reasoning_efforts: Vec::new(),
        default_reasoning_effort: None,
    }]
}

fn thread_params(ctx: &TurnContext, session: Option<&str>) -> Value {
    // `untrusted` was retired upstream; every interactive mode asks `on-request`, while Full
    // Access requests `never` approval.
    let approval_policy = match ctx.permission_mode {
        PermissionMode::FullAccess => "never",
        _ => "on-request",
    };
    // Plan interaction never writes, whatever the permission mode; outside plan mode each mode maps
    // to the provider sandbox that matches how much it may change without approval.
    let sandbox = match ctx.interaction_mode {
        InteractionMode::Plan => "read-only",
        _ => match ctx.permission_mode {
            PermissionMode::AutoAcceptEdits | PermissionMode::Auto => "workspace-write",
            PermissionMode::FullAccess => "danger-full-access",
            PermissionMode::Supervised => "read-only",
            _ => "read-only",
        },
    };
    let mut params = json!({
        "cwd": ctx.cwd.to_string_lossy(),
        "approvalPolicy": approval_policy,
        "sandbox": sandbox,
    });
    // The neutral sentinel means "let the CLI use its own configured defaults", so the request
    // must carry neither a model id nor an effort.
    if ctx.model != DEFAULT_MODEL_ID {
        params["model"] = json!(ctx.model);
        params["effort"] = json!(ctx.reasoning_effort);
    }
    if let Some(session) = session {
        params["threadId"] = Value::String(session.to_owned());
    }
    // A new-session instruction uses the protocol's developer-instruction field; the provider
    // applies it with its own system prompt instead of the user input list.
    if session.is_none()
        && let Some(instruction) = ctx
            .session_instructions
            .as_deref()
            .filter(|instruction| !instruction.is_empty())
    {
        params["developerInstructions"] = json!(instruction);
    }
    params
}

#[async_trait]
impl ProviderAdapter for CodexAdapter {
    fn provider_id(&self) -> &'static str {
        "codex"
    }

    fn placeholder_model_id(&self) -> Option<&'static str> {
        Some(DEFAULT_MODEL_ID)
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
            supports_session_fork: true,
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
        let Some(program) = self.program.as_ref() else {
            return ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some("`codex` was not found on PATH".to_owned()),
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
        match executable::probe_login(&program, &self.probe_args(&["login", "status"]), &self.env)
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

    /// Exposes the live local catalog: every catalog page, then the CLI's configured model when
    /// the catalog is empty, and the neutral sentinel only when configuration is unavailable too.
    /// The result is never empty.
    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        Ok(self.discover_models().await.unwrap_or_else(neutral_models))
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

        let monitor = Arc::new(ActivityMonitor::new());
        let mut browser_binding = BrowserMcpBinding {
            provider: "codex".to_owned(),
            actor: "codex".to_owned(),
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
        let mut extra_env = ctx.env.clone();
        let mut config_args = Vec::new();
        if let Some(access) = browser_access.as_ref() {
            extra_env.extend(browser_mcp::stdio_env(access));
            let command = browser_mcp::resolve_braid_command();
            config_args = if access.restricted_browser_only {
                browser_mcp::codex_subagent_config_args(&command, access)
            } else {
                let mut args = browser_mcp::codex_config_args(&command, access);
                args.extend(browser_mcp::codex_native_web_tools_disabled_args());
                args
            };
        }
        let AppServer {
            process,
            mut stdin,
            mut stdout,
            stderr,
        } = self
            .open_app_server(&ctx.cwd, &extra_env, &config_args)
            .await?;
        process::spawn_stderr_drain(
            stderr,
            "codex",
            Some(StderrAuthProbe {
                tx: tx.clone(),
                process: process.clone(),
                monitor: monitor.clone(),
            }),
        );

        let session = ctx.provider_session_id.clone();
        let thread_id = 2;
        let (method, params) = match session.as_deref() {
            Some(session) => ("thread/resume", thread_params(&ctx, Some(session))),
            None => ("thread/start", thread_params(&ctx, None)),
        };
        process::write_frame(&mut stdin, &protocol::request(thread_id, method, params)).await?;
        let response = protocol::await_response(&mut stdout, thread_id).await?;

        // `thread/resume` takes the wire thread id reported as `thread.id`; `thread.sessionId` is
        // a distinct provider identifier and is not a resume key. The persisted session must
        // therefore be the wire thread id so release, resume and persistence agree.
        let wire_thread_id = response
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| session.clone())
            .unwrap_or_else(|| ctx.thread_id.clone());

        // A headless app-server thread never generates a title of its own, so Braid only reads the
        // name the thread already carries and never writes one back.
        if let Some(title) = response
            .pointer("/thread/name")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
        {
            tx.send(NormalizedAgentEvent::TitleSuggested {
                title: title.to_owned(),
            })
            .await
            .map_err(|_| AdapterError::Cancelled)?;
        }

        tx.send(NormalizedAgentEvent::TurnStarted {
            provider_session_id: Some(wire_thread_id.clone()),
        })
        .await
        .map_err(|_| AdapterError::Cancelled)?;

        let runtime = Arc::new(TurnRuntime {
            thread_id: wire_thread_id.clone(),
            process: process.clone(),
            stdin: AsyncMutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            pending_questions: Mutex::new(HashMap::new()),
            pending_elicitations: Mutex::new(HashMap::new()),
            pending_approvals: Mutex::new(HashMap::new()),
            awaited: Mutex::new(HashMap::new()),
            monitor: monitor.clone(),
            next_id: AtomicU64::new(3),
            children: Mutex::new(HashMap::new()),
            usage_baseline: Mutex::new(None),
            last_usage: Mutex::new(None),
            context_window: Mutex::new(None),
        });

        let turn_start_id = runtime.next_request_id();
        let mut turn_params = json!({
            "threadId": runtime.thread_id,
            "input": protocol::turn_input(&ctx.provider_user_text(), &ctx.resolved_attachments),
        });
        // The neutral sentinel leaves effort unset so the CLI applies its own default.
        if ctx.model != DEFAULT_MODEL_ID {
            turn_params["effort"] = json!(ctx.reasoning_effort);
        }
        runtime
            .write(&protocol::request(turn_start_id, "turn/start", turn_params))
            .await?;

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
            process::fail_on_closed_stream(&monitor, &reader_runtime.process, &reader_tx, "codex")
                .await;
        });
        process::spawn_streaming_watchdog(
            runtime.monitor.clone(),
            runtime.process.clone(),
            self.watchdog,
            tx,
            "codex",
            None,
        );

        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: Some(wire_thread_id),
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
        runtime.monitor.touch();
        let id = runtime.next_request_id();
        let reply = runtime.await_reply(id);
        let request = protocol::request(
            id,
            "turn/steer",
            json!({
                "threadId": runtime.thread_id,
                "text": input.text,
                "input": protocol::turn_input(&input.text, &input.resolved_attachments),
            }),
        );
        if let Err(error) = runtime.write(&request).await {
            runtime.abandon_reply(id);
            return Err(error);
        }
        match tokio::time::timeout(REPLY_TIMEOUT, reply).await {
            Ok(Ok(Ok(_))) => Ok(SteerAck { accepted: true }),
            Ok(Ok(Err(error))) => Err(error),
            Ok(Err(_)) => Err(AdapterError::Protocol(
                "turn/steer reply channel closed".to_owned(),
            )),
            Err(_) => Err(AdapterError::Protocol(
                "turn/steer was not acknowledged by the provider".to_owned(),
            )),
        }
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        let Some(runtime) = self.turns.remove(&handle.turn_id) else {
            return Ok(());
        };
        runtime.monitor.cancel();
        let id = runtime.next_request_id();
        let _ = runtime
            .write(&protocol::request(
                id,
                "turn/interrupt",
                json!({ "threadId": runtime.thread_id }),
            ))
            .await;
        runtime.process.terminate().await;
        Ok(())
    }

    async fn fork_session(&self, session_id: &str, cwd: &Path) -> Result<String, AdapterError> {
        let AppServer {
            process,
            mut stdin,
            mut stdout,
            stderr,
        } = self.open_app_server(cwd, &[], &[]).await?;
        process::spawn_stderr_drain(stderr, "codex", None);
        let outcome = exchange_request(
            &mut stdin,
            &mut stdout,
            "thread/fork",
            json!({ "threadId": session_id }),
        )
        .await;
        // The reply carries the whole result, so the child is released right away; later turns
        // spawn their own process against the forked thread.
        process.terminate().await;
        let response = outcome?;
        response
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .or_else(|| response.get("threadId").and_then(Value::as_str))
            .or_else(|| response.get("thread_id").and_then(Value::as_str))
            .or_else(|| response.get("id").and_then(Value::as_str))
            .map(str::to_owned)
            .ok_or_else(|| {
                AdapterError::Protocol("thread/fork response carried no thread id".to_owned())
            })
    }

    async fn rewind(&self, session_id: &str, num_turns: u64) -> Result<(), AdapterError> {
        let cwd = std::env::current_dir().map_err(|error| AdapterError::Io(error.to_string()))?;
        let AppServer {
            process,
            mut stdin,
            mut stdout,
            stderr,
        } = self.open_app_server(&cwd, &[], &[]).await?;
        process::spawn_stderr_drain(stderr, "codex", None);
        let outcome = exchange_request(
            &mut stdin,
            &mut stdout,
            "thread/rollback",
            json!({ "threadId": session_id, "numTurns": num_turns }),
        )
        .await;
        process.terminate().await;
        outcome.map(|_| ())
    }

    /// Terminates every tracked child bound to `session_id`, active or idle, without waiting for
    /// the idle reaper.
    async fn generate_lightweight(
        &self,
        request: braid_core::ports::LightweightRequest,
    ) -> Result<String, AdapterError> {
        crate::lightweight::generate_via_turn(self, request).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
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
        agent_session_cleanup::validate_session_id(session_id).map_err(AdapterError::Internal)?;
        let mut cli_error = None;
        if let Some(program) = self.program.as_ref() {
            let program = program.to_string_lossy().into_owned();
            let args = vec![
                "delete".to_owned(),
                "--force".to_owned(),
                session_id.to_owned(),
            ];
            match agent_session_cleanup::run_cleanup_command(&program, &args, &self.env, home).await
            {
                Ok(()) => return Ok(ProviderSessionCleanup::Deleted { removed: 1 }),
                Err(error) => cli_error = Some(error),
            }
        }
        match agent_session_cleanup::delete_codex_session_records(home, session_id) {
            Ok(ProviderSessionCleanup::Deleted { removed }) => match cli_error {
                Some(error) => Err(AdapterError::Protocol(format!(
                    "codex delete failed after removing {removed} local rollout file(s); \
                     subagent sessions or provider state may remain: {error}"
                ))),
                None => Err(AdapterError::Unsupported(format!(
                    "codex executable not found; removed {removed} local rollout file(s), \
                     provider session cleanup is incomplete"
                ))),
            },
            Ok(ProviderSessionCleanup::NotFound) => match cli_error {
                Some(error) => Err(error),
                None => Ok(ProviderSessionCleanup::NotFound),
            },
            Ok(other) => Ok(other),
            Err(error) => Err(AdapterError::Internal(error)),
        }
    }

    /// Reap completed idle children on the adapter's configured `idle_process_reap_secs` budget.
    async fn reap_idle_processes(&self) {
        self.reap_idle_once().await;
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
        let pending = runtime
            .pending_approvals
            .lock_or_recover()
            .remove(request_id)
            .ok_or_else(|| AdapterError::Protocol(format!("no pending approval {request_id}")))?;
        let approved = matches!(
            decision.outcome,
            ApprovalOutcome::Approved | ApprovalOutcome::Answered
        );
        // "Always" in the client vocabulary means the provider should stop asking for the same call
        // within this session, which is exactly what each family's session-wide value expresses.
        let session_wide =
            decision.modified_input.as_ref().and_then(Value::as_str) == Some("always");
        let result =
            protocol::approval_reply(pending.family, &pending.params, approved, session_wide);
        let written = runtime
            .write(&protocol::response(pending.raw_id, result))
            .await;
        runtime.monitor.resume();
        written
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
        let raw_id = runtime
            .pending
            .lock_or_recover()
            .remove(request_id)
            .ok_or_else(|| AdapterError::Protocol(format!("no pending question {request_id}")))?;
        let question_ids = runtime
            .pending_questions
            .lock_or_recover()
            .remove(request_id)
            .unwrap_or_default();
        // A form-mode MCP elicitation keeps its request params, which carry the schema the reply's
        // typed content is built from.
        let elicitation = runtime
            .pending_elicitations
            .lock_or_recover()
            .remove(request_id);
        let result = match elicitation {
            Some(params) => protocol::elicitation_response(&params, &answers),
            None => protocol::user_input_response(&question_ids, &answers),
        };
        let written = runtime.write(&protocol::response(raw_id, result)).await;
        runtime.monitor.resume();
        written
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
    let Some(method) = frame.get("method").and_then(Value::as_str) else {
        // A reply to an adapter-initiated request ("id" and either "result" or "error") is routed
        // to the caller awaiting it; anything else without a method is not meaningful here.
        if let Some(id) = frame.get("id").and_then(Value::as_u64) {
            let result = match frame.get("error") {
                Some(error) => Err(AdapterError::Protocol(error.to_string())),
                None => Ok(frame.get("result").cloned().unwrap_or(Value::Null)),
            };
            runtime.complete_reply(id, result);
        }
        return false;
    };
    let params = frame.get("params").cloned().unwrap_or(Value::Null);

    // Item and turn notifications for a launched child thread belong to that child run; they never
    // reach the parent's own text, reasoning, tool or terminal stream.
    if let Some(thread) = params.get("threadId").and_then(Value::as_str)
        && thread != runtime.thread_id
    {
        if runtime.is_child(thread) {
            handle_child_frame(runtime, thread, method, &params, tx).await;
        }
        return false;
    }

    if protocol::is_user_input_method(method) {
        runtime.monitor.pause();
        let raw_id = frame.get("id").cloned().unwrap_or(Value::Null);
        let request_id = protocol::id_to_string(&raw_id);
        runtime
            .pending
            .lock_or_recover()
            .insert(request_id.clone(), raw_id);
        runtime.pending_questions.lock_or_recover().insert(
            request_id.clone(),
            protocol::user_input_question_ids(&params),
        );
        send(
            tx,
            NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind: ApprovalKind::UserInputQuestion,
                request: protocol::user_input_request(&params),
            },
        )
        .await;
        return false;
    }

    if protocol::is_elicitation_method(method) {
        let raw_id = frame.get("id").cloned().unwrap_or(Value::Null);
        let request_id = protocol::id_to_string(&raw_id);
        // A form this host can render becomes an ordinary question; a URL or OpenAI-specific form
        // is declined so the MCP tool call continues instead of waiting for an answer forever.
        let Some(payload) = protocol::elicitation_payload(&params) else {
            let mode = params
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            tracing::warn!(
                %request_id,
                mode,
                "declining an MCP elicitation this host cannot render"
            );
            let reply = protocol::elicitation_declined("decline");
            let _ = runtime.write(&protocol::response(raw_id, reply)).await;
            return false;
        };
        runtime.monitor.pause();
        runtime
            .pending
            .lock_or_recover()
            .insert(request_id.clone(), raw_id);
        runtime
            .pending_elicitations
            .lock_or_recover()
            .insert(request_id.clone(), params.clone());
        send(
            tx,
            NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind: ApprovalKind::UserInputQuestion,
                request: ApprovalRequest {
                    tool_name: Some("mcp_elicitation".to_owned()),
                    command: None,
                    payload,
                },
            },
        )
        .await;
        return false;
    }

    if let Some(family) = protocol::approval_family(method) {
        runtime.monitor.pause();
        let raw_id = frame.get("id").cloned().unwrap_or(Value::Null);
        let request_id = protocol::id_to_string(&raw_id);
        let request = protocol::approval_request(method, &params);
        runtime.pending_approvals.lock_or_recover().insert(
            request_id.clone(),
            PendingApproval {
                raw_id,
                family,
                params: params.clone(),
            },
        );
        send(
            tx,
            NormalizedAgentEvent::ApprovalRequested {
                request_id,
                kind: ApprovalKind::ToolApproval,
                request,
            },
        )
        .await;
        return false;
    }

    match method {
        "item/agentMessage/delta" => {
            if let Some(text) = protocol::delta_text(&params) {
                runtime.monitor.set_stage(ActivityStage::Streaming);
                let item_id = protocol::item_id(&params);
                let segment_id = (!item_id.is_empty()).then_some(item_id);
                send(tx, NormalizedAgentEvent::TextDelta { text, segment_id }).await;
            }
            false
        }
        "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
            if let Some(text) = protocol::delta_text(&params) {
                runtime.monitor.set_stage(ActivityStage::Reasoning);
                let item_id = protocol::item_id(&params);
                let suffix = if method == "item/reasoning/summaryTextDelta" {
                    ":summary"
                } else {
                    ""
                };
                let segment_id = (!item_id.is_empty()).then(|| format!("{item_id}{suffix}"));
                send(
                    tx,
                    NormalizedAgentEvent::ReasoningDelta { text, segment_id },
                )
                .await;
            }
            false
        }
        "item/started" => {
            if let Some(item) = params.get("item") {
                register_agent_team_item(runtime, item, tx).await;
                if protocol::is_tool_item(item) {
                    runtime.monitor.set_stage(ActivityStage::ToolRunning);
                    send(
                        tx,
                        NormalizedAgentEvent::ToolStarted {
                            tool_call_id: protocol::item_own_id(item),
                            name: protocol::item_name(item),
                            input: item.clone(),
                        },
                    )
                    .await;
                }
            }
            false
        }
        "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
            if let Some(chunk) = protocol::delta_text(&params) {
                runtime.monitor.set_stage(ActivityStage::ToolRunning);
                send(
                    tx,
                    NormalizedAgentEvent::ToolOutput {
                        tool_call_id: protocol::item_id(&params),
                        chunk,
                    },
                )
                .await;
            }
            false
        }
        "item/completed" => {
            if let Some(item) = params.get("item") {
                register_agent_team_item(runtime, item, tx).await;
                if protocol::is_tool_item(item) {
                    send(
                        tx,
                        NormalizedAgentEvent::ToolCompleted {
                            tool_call_id: protocol::item_own_id(item),
                            status: protocol::tool_status(item),
                            output_preview: protocol::tool_output_preview(item),
                            exit_code: protocol::tool_exit_code(item),
                            metadata: protocol::tool_metadata(item),
                        },
                    )
                    .await;
                    runtime.monitor.set_stage(ActivityStage::Streaming);
                }
            }
            false
        }
        "thread/name/updated" => {
            let thread = params.get("threadId").and_then(Value::as_str);
            let title = params.get("threadName").and_then(Value::as_str);
            if thread == Some(runtime.thread_id.as_str())
                && let Some(title) = title.filter(|title| !title.is_empty())
            {
                send(
                    tx,
                    NormalizedAgentEvent::TitleSuggested {
                        title: title.to_owned(),
                    },
                )
                .await;
            }
            false
        }
        "thread/compacted" => {
            runtime.monitor.touch();
            send(
                tx,
                NormalizedAgentEvent::ContextCompacted {
                    before_tokens: params.get("beforeTokens").and_then(Value::as_u64),
                    after_tokens: params.get("afterTokens").and_then(Value::as_u64),
                    failed: params
                        .get("failed")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    reason: params
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                },
            )
            .await;
            false
        }
        "turn/plan/updated" => {
            let todos = protocol::plan_todos(&params);
            if !todos.is_empty() {
                let turn_id = params
                    .get("turnId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .unwrap_or("turn");
                let tool_call_id = format!("plan:{turn_id}");
                let input = json!({
                    "plan": params.get("plan").cloned().unwrap_or_else(|| Value::Array(Vec::new())),
                });
                send(
                    tx,
                    NormalizedAgentEvent::ToolStarted {
                        tool_call_id: tool_call_id.clone(),
                        name: "update_plan".to_owned(),
                        input,
                    },
                )
                .await;
                send(
                    tx,
                    NormalizedAgentEvent::ToolCompleted {
                        tool_call_id,
                        status: ToolCallStatus::Completed,
                        output_preview: None,
                        exit_code: None,
                        metadata: Some(braid_protocol::domain::ToolCallMetadata {
                            todos,
                            ..Default::default()
                        }),
                    },
                )
                .await;
            }
            false
        }
        "thread/tokenUsage/updated" => {
            if let Some((total, last)) = protocol::thread_token_usage(&params) {
                runtime.record_token_usage(&total, &last);
            }
            let window = runtime.remember_context_window(protocol::context_window(&params));
            if let (Some(used_tokens), Some(window_tokens)) =
                (protocol::last_context_tokens(&params), window)
            {
                send(
                    tx,
                    NormalizedAgentEvent::ContextUsageUpdated {
                        used_tokens,
                        window_tokens,
                    },
                )
                .await;
            }
            false
        }
        "turn/completed" => {
            runtime.monitor.finish();
            send(
                tx,
                NormalizedAgentEvent::TurnCompleted {
                    usage: protocol::usage(params.get("usage")).or_else(|| runtime.last_usage()),
                },
            )
            .await;
            // The child is left running because the resumed provider session keeps its
            // rollout/writer lock until the process exits; the next turn on the same session
            // releases it before spawning its own process.
            false
        }
        "error" => {
            let code = params
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("provider_error")
                .to_owned();
            let message = params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("provider reported an error")
                .to_owned();
            runtime.monitor.finish();
            if protocol::is_auth_failure(&code, &message) {
                send(
                    tx,
                    NormalizedAgentEvent::AuthRequired {
                        message: sanitize_provider_message(&format!("{code}: {message}")),
                    },
                )
                .await;
            } else {
                send(
                    tx,
                    NormalizedAgentEvent::TurnFailed {
                        error_code: code,
                        message: sanitize_provider_message(&message),
                    },
                )
                .await;
            }
            runtime.process.terminate().await;
            true
        }
        _ => {
            unknown_server_request(runtime, frame, method).await;
            false
        }
    }
}

/// Answers one server-initiated request this adapter does not implement with a JSON-RPC error.
///
/// A notification has no id and stays ignored; a request with an id must be answered or the
/// provider keeps waiting for a reply that never comes.
async fn unknown_server_request(runtime: &TurnRuntime, frame: &Value, method: &str) {
    let Some(raw_id) = frame.get("id").cloned() else {
        return;
    };
    let reply = json!({
        "jsonrpc": "2.0",
        "id": raw_id,
        "error": { "code": -32601, "message": format!("method not found: {method}") },
    });
    if let Err(error) = runtime.write(&reply).await {
        tracing::debug!(%error, %method, "failed to answer an unknown server request");
    }
}

/// Launch details carried by a agent_team tool item that spawns a child thread.
struct AgentTeamLaunch {
    child_thread_id: String,
    parent_tool_call_id: String,
    title: String,
    prompt: String,
}

/// Reads a agent_team tool item as a child-thread launch.
fn agent_team_launch(item: &Value) -> Option<AgentTeamLaunch> {
    if item.get("type").and_then(Value::as_str)
        != Some("__BRAID_EXTERNAL_CODEX_AGENT_TEAM_TOOL_CALL__")
    {
        return None;
    }
    let child_thread_id = item
        .get("newThreadId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            item.get("receiverThreadIds")
                .and_then(Value::as_array)
                .and_then(|ids| {
                    ids.iter()
                        .find_map(|id| id.as_str().filter(|id| !id.is_empty()))
                })
        })?
        .to_owned();
    let prompt = item
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let title = if prompt.is_empty() {
        item.get("tool")
            .and_then(Value::as_str)
            .unwrap_or("spawn_agent")
            .to_owned()
    } else {
        prompt.clone()
    };
    Some(AgentTeamLaunch {
        child_thread_id,
        parent_tool_call_id: protocol::item_own_id(item),
        title,
        prompt,
    })
}

/// Registers a agent_team item's child thread and reports it once.
async fn register_agent_team_item(
    runtime: &TurnRuntime,
    item: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    let Some(launch) = agent_team_launch(item) else {
        return;
    };
    if !runtime.start_child(&launch.child_thread_id) {
        return;
    }
    let _ = tx
        .send(NormalizedAgentEvent::SubagentStarted {
            subagent_id: launch.child_thread_id,
            parent_tool_call_id: Some(launch.parent_tool_call_id),
            title: launch.title,
            prompt: launch.prompt,
            capabilities: codex_child_capabilities(),
        })
        .await;
}

/// Projects one notification of a known child thread onto the parent stream.
async fn handle_child_frame(
    runtime: &TurnRuntime,
    thread: &str,
    method: &str,
    params: &Value,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    match method {
        "item/agentMessage/delta" => {
            if let Some(text) = protocol::delta_text(params) {
                send_child_item(tx, thread, SubagentItemKind::Message, text).await;
            }
        }
        "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
            if let Some(text) = protocol::delta_text(params) {
                send_child_item(tx, thread, SubagentItemKind::Reasoning, text).await;
            }
        }
        "item/started" => {
            if let Some(item) = params.get("item")
                && protocol::is_tool_item(item)
            {
                let text = format!("{} {item}", protocol::item_name(item));
                send_child_item(tx, thread, SubagentItemKind::Tool, text).await;
            }
        }
        // A completed child item is already covered by its start, so it is never repeated.
        "item/completed" => {}
        "turn/completed" => {
            if runtime.finish_child(thread) {
                let _ = tx
                    .send(NormalizedAgentEvent::SubagentCompleted {
                        subagent_id: thread.to_owned(),
                        status: SubagentStatus::Completed,
                        result_preview: None,
                        error_code: None,
                    })
                    .await;
            }
        }
        "turn/failed" => {
            if runtime.finish_child(thread) {
                let _ = tx
                    .send(NormalizedAgentEvent::SubagentCompleted {
                        subagent_id: thread.to_owned(),
                        status: SubagentStatus::Failed,
                        result_preview: None,
                        error_code: params
                            .get("code")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    })
                    .await;
            }
        }
        _ => {}
    }
}

/// Publishes one bounded child item.
async fn send_child_item(
    tx: &mpsc::Sender<NormalizedAgentEvent>,
    thread: &str,
    kind: SubagentItemKind,
    text: String,
) {
    let _ = tx
        .send(NormalizedAgentEvent::SubagentItem {
            subagent_id: thread.to_owned(),
            kind,
            text,
            blob_sha256: None,
        })
        .await;
}

/// Capability bits a Codex agent_team child thread supports.
fn codex_child_capabilities() -> SubagentCapabilities {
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
    fn provider_messages_are_redacted_and_bounded() {
        let token = "0123456789abcdef".repeat(4);
        let message = format!("Bearer {token} and api_key={token}");
        let sanitized = sanitize_provider_message(&message);
        assert!(!sanitized.contains(&token), "{sanitized}");
        assert!(sanitized.contains("[redacted]"), "{sanitized}");

        let long = "é".repeat(MAX_PROVIDER_MESSAGE_BYTES);
        let bounded = sanitize_provider_message(&long);
        assert!(bounded.len() <= MAX_PROVIDER_MESSAGE_BYTES);
        assert!(!bounded.is_empty());
    }
}
