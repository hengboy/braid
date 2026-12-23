//! Native adapter for the Antigravity CLI (`agy`) over ACP v1 stdio.
//!
//! All ACP transport, framing, approval matching, session resume/fork and steering live in the
//! shared [`crate::acp::client::AcpClientEngine`]. This adapter supplies Antigravity-specific CLI
//! discovery, version and login probing, grouped model/effort discovery via `agy models`, and
//! native permission-mode flags.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderSessionCleanup, SteerAck,
    SteerInput, TurnContext, TurnHandle, UserInputAnswers,
};
use braid_core::redaction::redact;
use braid_protocol::domain::{ApprovalDecision, PermissionMode};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use tokio::sync::mpsc;

use crate::acp::client::{AcpClientEngine, AcpTurnLaunch};
use crate::agent_session_cleanup;
use crate::executable;
use crate::process::WatchdogTimeouts;

use super::protocol;

/// Stable provider identifier for the built-in Antigravity CLI adapter.
pub const PROVIDER_ID: &str = "antigravity";

/// Default CLI program name resolved via `PATH`.
const DEFAULT_PROGRAM: &str = "agy";

/// Upper bound on `agy --version` and `agy models` probes so cold-start discovery completes
/// reliably while host startup still keeps its own 4s background-probe budget.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Short TTL for cached `agy models` results so back-to-back `probe_health` + `list_models` calls
/// during registry discovery run `agy models` only once.
const CATALOG_CACHE_TTL: Duration = Duration::from_secs(30);

/// Maximum UTF-8 byte length of a provider-supplied diagnostic retained by this adapter.
const MAX_PROVIDER_MESSAGE_BYTES: usize = 4 * 1024;

/// Masks credentials and bounds the length of a provider-supplied message before it is surfaced.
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

/// Drives the locally installed Antigravity CLI (`agy`) via `agy acp`.
pub struct AntigravityAdapter {
    program: String,
    acp_args: Vec<String>,
    version_args: Vec<String>,
    models_args: Vec<String>,
    env: Vec<(String, String)>,
    engine: AcpClientEngine,
    cached_models: Mutex<Option<(Instant, Vec<ModelDescriptor>)>>,
}

impl Default for AntigravityAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl AntigravityAdapter {
    /// Creates an adapter targeting `agy` resolved from `PATH`.
    pub fn new() -> Self {
        Self {
            program: DEFAULT_PROGRAM.to_owned(),
            acp_args: vec!["acp".to_owned()],
            version_args: vec!["--version".to_owned()],
            models_args: vec!["models".to_owned()],
            env: Vec::new(),
            engine: AcpClientEngine::new(),
            cached_models: Mutex::new(None),
        }
    }

    /// Overrides the executable and subcommand argument vectors (used by deterministic fixtures).
    pub fn with_program(
        mut self,
        program: impl Into<String>,
        acp_args: Vec<String>,
        version_args: Vec<String>,
        models_args: Vec<String>,
    ) -> Self {
        self.program = program.into();
        self.acp_args = acp_args;
        self.version_args = version_args;
        self.models_args = models_args;
        self
    }

    /// Adds child-process environment overrides scoped to this adapter.
    /// Overlays the host proxy environment on every Antigravity child.
    pub fn with_proxy_env(mut self, proxy_env: &braid_core::proxy::ProxyEnv) -> Self {
        self.env.extend(proxy_env.entries().iter().cloned());
        self
    }

    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = env;
        self
    }

    /// Overrides the per-turn staged silence budgets as `(streaming, reasoning, tool_running)`.
    pub fn with_watchdog_timeouts(
        mut self,
        streaming: Duration,
        reasoning: Duration,
        tool_running: Duration,
    ) -> Self {
        self.engine = self.engine.with_watchdog_timeouts(WatchdogTimeouts {
            streaming,
            reasoning,
            tool_running,
        });
        self
    }

    /// Sets the absolute deadline budget of one provider-managed background wait.
    pub fn with_background_wait_timeout(mut self, timeout: Duration) -> Self {
        self.engine = self.engine.with_background_wait_timeout(timeout);
        self
    }

    fn resolve_program(&self) -> Option<String> {
        let candidate = Path::new(&self.program);
        if candidate.components().count() > 1 {
            candidate.is_file().then(|| self.program.clone())
        } else {
            executable::find_executable(&self.program)
                .map(|path| path.to_string_lossy().into_owned())
        }
    }

    async fn run_probe(
        &self,
        program: &str,
        args: &[String],
    ) -> Result<std::process::Output, String> {
        let mut command = tokio::process::Command::new(program);
        command.args(args);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        match tokio::time::timeout(PROBE_TIMEOUT, command.output()).await {
            Ok(Ok(output)) => Ok(output),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("probe timed out".to_owned()),
        }
    }

    fn cached_catalog(&self) -> Option<Vec<ModelDescriptor>> {
        let guard = self
            .cached_models
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (at, models) = guard.as_ref()?;
        (at.elapsed() < CATALOG_CACHE_TTL && !models.is_empty()).then(|| models.clone())
    }

    fn store_catalog(&self, models: Vec<ModelDescriptor>) {
        if models.is_empty() {
            return;
        }
        *self
            .cached_models
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some((Instant::now(), models));
    }

    async fn probe_models(&self, program: &str) -> Result<Vec<ModelDescriptor>, ModelProbeError> {
        let output = self
            .run_probe(program, &self.models_args)
            .await
            .map_err(ModelProbeError::Other)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let combined = format!("{stdout}\n{stderr}");
        if protocol::mentions_antigravity_auth_failure(&combined) {
            return Err(ModelProbeError::Unauthenticated(sanitize_provider_message(
                stderr
                    .lines()
                    .chain(stdout.lines())
                    .map(str::trim)
                    .find(|line| !line.is_empty())
                    .unwrap_or("authentication required"),
            )));
        }
        if !output.status.success() {
            let reason = stderr
                .lines()
                .chain(stdout.lines())
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("agy models exited with an error");
            return Err(ModelProbeError::Other(sanitize_provider_message(reason)));
        }
        let models = protocol::parse_models_output(&stdout);
        self.store_catalog(models.clone());
        Ok(models)
    }

    fn merged_env(&self, turn_env: &[(String, String)]) -> Vec<(String, String)> {
        let mut combined = self.env.clone();
        combined.extend(turn_env.iter().cloned());
        combined
    }
}

enum ModelProbeError {
    Unauthenticated(String),
    Other(String),
}

#[async_trait]
impl ProviderAdapter for AntigravityAdapter {
    fn provider_id(&self) -> &'static str {
        PROVIDER_ID
    }

    fn placeholder_model_id(&self) -> Option<&'static str> {
        Some("antigravity/default")
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_active_steering: true,
            supports_queued_messages: false,
            supports_interrupt_restart: false,
            supports_active_approval: true,
            supports_reasoning_effort: true,
            supports_plan_mode: true,
            supports_session_resume: true,
            supports_session_fork: true,
            supports_agent_extensions: true,
            permission_modes: vec![
                PermissionMode::Supervised,
                PermissionMode::AutoAcceptEdits,
                PermissionMode::FullAccess,
            ],
            ..ProviderCapabilities::default()
        }
    }

    async fn probe_health(&self) -> ProviderHealth {
        let Some(program) = self.resolve_program() else {
            return ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some(format!("`{}` was not found", self.program)),
            };
        };

        let version = match self.run_probe(&program, &self.version_args).await {
            Ok(output) if output.status.success() => {
                protocol::parse_version(&String::from_utf8_lossy(&output.stdout))
            }
            _ => None,
        };

        match self.probe_models(&program).await {
            Ok(_) => ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: version.or(Some(program)),
            },
            Err(ModelProbeError::Unauthenticated(reason)) => ProviderHealth {
                status: ProviderHealthStatus::Unauthenticated,
                detail: Some(reason),
            },
            Err(ModelProbeError::Other(reason)) => ProviderHealth {
                status: ProviderHealthStatus::Error,
                detail: Some(reason),
            },
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        if let Some(cached) = self.cached_catalog() {
            return Ok(cached);
        }
        let Some(program) = self.resolve_program() else {
            return Ok(vec![protocol::fallback_model()]);
        };
        match self.probe_models(&program).await {
            Ok(models) if !models.is_empty() => Ok(models),
            _ => Ok(vec![protocol::fallback_model()]),
        }
    }

    async fn start_turn(
        &self,
        mut ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        let command = self
            .resolve_program()
            .unwrap_or_else(|| self.program.clone());
        let (desired_model, desired_effort) =
            protocol::resolve_model_and_effort(&ctx.model, ctx.reasoning_effort.as_deref());
        let args = protocol::acp_launch_args(&self.acp_args, ctx.permission_mode);
        ctx.env = self.merged_env(&ctx.env);

        let launch = AcpTurnLaunch {
            provider_id: PROVIDER_ID,
            command,
            args,
            supports_active_steering: true,
            apply_session_config: true,
            desired_model,
            desired_effort,
            waits_for_background_work: true,
        };
        self.engine.start_turn(launch, ctx, tx).await
    }

    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.engine.steer_turn(PROVIDER_ID, handle, input).await
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        self.engine.cancel(handle).await
    }

    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError> {
        self.engine
            .respond_approval(handle, request_id, decision)
            .await
    }

    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError> {
        self.engine
            .respond_user_input(handle, request_id, answers)
            .await
    }

    async fn fork_session(&self, session_id: &str, cwd: &Path) -> Result<String, AdapterError> {
        let command = self
            .resolve_program()
            .unwrap_or_else(|| self.program.clone());
        let binding = crate::acp::browser_mcp::BrowserMcpBinding {
            provider: PROVIDER_ID.to_owned(),
            actor: PROVIDER_ID.to_owned(),
            thread_id: None,
            turn_id: None,
            project_id: None,
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            collab_leaf: false,
        };
        let browser_access = crate::acp::browser_mcp::resolve_access(&binding).await;
        self.engine
            .fork_session(crate::acp::client::AcpForkRequest {
                provider_id: PROVIDER_ID,
                command: &command,
                args: &self.acp_args,
                session_id,
                cwd,
                env: &self.env,
                browser_access: browser_access.as_ref(),
            })
            .await
    }

    async fn generate_lightweight(
        &self,
        request: braid_core::ports::LightweightRequest,
    ) -> Result<String, AdapterError> {
        crate::lightweight::generate_via_turn(self, request).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        self.engine.close_session(session_id).await
    }

    async fn delete_session_records(
        &self,
        home: &Path,
        session_id: &str,
    ) -> Result<ProviderSessionCleanup, AdapterError> {
        agent_session_cleanup::validate_session_id(session_id).map_err(AdapterError::Internal)?;
        let args = vec![
            "conversations".to_owned(),
            "clean".to_owned(),
            "-y".to_owned(),
            session_id.to_owned(),
        ];
        agent_session_cleanup::run_cleanup_command(&self.program, &args, &self.env, home).await?;
        Ok(ProviderSessionCleanup::Deleted { removed: 1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_messages_are_redacted_and_bounded() {
        let token = "0123456789abcdef".repeat(4);
        let message = format!("auth error: Bearer {token}");
        let sanitized = sanitize_provider_message(&message);
        assert!(!sanitized.contains(&token), "{sanitized}");
        assert!(sanitized.contains("[redacted]"), "{sanitized}");

        let long = "é".repeat(MAX_PROVIDER_MESSAGE_BYTES);
        let bounded = sanitize_provider_message(&long);
        assert!(bounded.len() <= MAX_PROVIDER_MESSAGE_BYTES);
        assert!(!bounded.is_empty());
    }
}
