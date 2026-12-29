//! Generic adapter for any agent that speaks the Agent Client Protocol v1 over stdio.
//!
//! All ACP wire transport, permission handling, session resumption and streaming normalisation
//! live in the shared [`super::client::AcpClientEngine`]; this module binds it to a configured
//! [`AcpAgentConfig`].
//!
//! ACP v1 exposes no provider-hook configuration or observation callback: the handshake and session
//! configuration only carry client capabilities, model and effort options. No provider hook is
//! mapped or fabricated for the host's observation-only `hooks.toml`; ACP notifications normalized
//! by the engine are the observation surface, and permission requests stay on the ACP adapter path.

use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use braid_core::config::AcpAgentConfig;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, SteerAck, SteerInput, TurnContext,
    TurnHandle, UserInputAnswers,
};
use braid_protocol::domain::{ApprovalDecision, PermissionMode};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use braid_protocol::http::AgentExtensionEntry;
use tokio::sync::mpsc;

use crate::acp::browser_mcp::{self, BrowserMcpBinding};
use crate::executable;
use crate::process::WatchdogTimeouts;

use super::client::{AcpClientEngine, AcpForkRequest, AcpTurnLaunch};

/// Upper bound on the passive `initialize` probe used for health and capability discovery.
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);

/// Drives one configured ACP v1 agent executable.
pub struct AcpAdapter {
    provider_id: &'static str,
    config: AcpAgentConfig,
    engine: AcpClientEngine,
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
            engine: AcpClientEngine::new(),
        }
    }

    /// Overrides the per-turn staged silence budgets as `(streaming, reasoning, tool_running)`.
    ///
    /// The budgets guard one ACP child; expiry fails that turn and terminates its process group.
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
        let discovered = self.engine.cached_capabilities();
        ProviderCapabilities {
            supports_active_steering: false,
            supports_queued_messages: false,
            supports_interrupt_restart: false,
            supports_active_approval: true,
            supports_reasoning_effort: false,
            supports_plan_mode: false,
            supports_session_resume: discovered.is_some_and(|caps| caps.can_resume()),
            supports_session_fork: discovered.is_some_and(|caps| caps.fork),
            supports_agent_extensions: true,
            permission_modes: vec![PermissionMode::Supervised, PermissionMode::FullAccess],
            ..ProviderCapabilities::default()
        }
    }

    fn agent_extensions(&self) -> Vec<AgentExtensionEntry> {
        self.engine.cached_agent_extensions()
    }

    async fn probe_health(&self) -> ProviderHealth {
        if !self.command_available() {
            return ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some(format!("`{}` was not found", self.config.command)),
            };
        }
        let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
        match self
            .engine
            .probe_capabilities(
                self.provider_id,
                &self.config.command,
                &self.config.args,
                &cwd,
                &[],
                PROBE_TIMEOUT,
            )
            .await
        {
            Ok(_) => ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some(self.config.command.clone()),
            },
            Err(AdapterError::AuthRequired(message)) => ProviderHealth {
                status: ProviderHealthStatus::Unauthenticated,
                detail: Some(message),
            },
            Err(error) => ProviderHealth {
                status: ProviderHealthStatus::Error,
                detail: Some(error.to_string()),
            },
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
        let launch = AcpTurnLaunch {
            provider_id: self.provider_id,
            command: self.config.command.clone(),
            args: self.config.args.clone(),
            supports_active_steering: false,
            apply_session_config: true,
            desired_model: None,
            desired_effort: None,
            waits_for_background_work: false,
        };
        self.engine.start_turn(launch, ctx, tx).await
    }

    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        self.engine
            .steer_turn(self.provider_id, handle, input)
            .await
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
        let binding = BrowserMcpBinding {
            provider: self.provider_id.to_owned(),
            actor: self.provider_id.to_owned(),
            thread_id: None,
            turn_id: None,
            project_id: None,
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: false,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
        };
        let browser_access = browser_mcp::resolve_access(&binding).await;
        self.engine
            .fork_session(AcpForkRequest {
                provider_id: self.provider_id,
                command: &self.config.command,
                args: &self.config.args,
                session_id,
                cwd,
                env: &[],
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
}
