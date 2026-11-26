//! Ports the host core uses to reach agent providers and secret backends.
//!
//! The persistence and scheduling layers depend on these abstractions instead of a concrete CLI
//! driver or keyring backend, which keeps provider-specific process handling and credential
//! storage outside the core. Events are normalised here so the runtime never has to understand a
//! provider's own wire format.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalRequest, InteractionMode, PermissionMode,
    ToolCallStatus, TurnUsage, UserMessage,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderSummary,
};
use serde::{Deserialize, Serialize};

/// An agent event normalised from a provider-specific wire format.
///
/// The tagged representation is shared by the in-flight broadcast path and the persisted event
/// log, so a resumed client decodes both through the same type. `Unknown` keeps a frame from a
/// newer adapter from failing the whole decode.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NormalizedAgentEvent {
    /// The provider accepted the turn and, when it has one, its resumable session id.
    TurnStarted { provider_session_id: Option<String> },
    /// Incremental assistant answer text.
    TextDelta { text: String },
    /// Incremental reasoning text.
    ReasoningDelta { text: String },
    /// A tool invocation began.
    ToolStarted {
        tool_call_id: String,
        name: String,
        input: serde_json::Value,
    },
    /// Incremental output produced by a running tool.
    ToolOutput { tool_call_id: String, chunk: String },
    /// A tool invocation finished with a terminal status.
    ToolCompleted {
        tool_call_id: String,
        status: ToolCallStatus,
        output_preview: Option<String>,
    },
    /// The provider needs a human decision before it may continue.
    ApprovalRequested {
        request_id: String,
        kind: ApprovalKind,
        request: ApprovalRequest,
    },
    /// The provider's local credentials are missing, expired or rejected.
    AuthRequired { message: String },
    /// The turn finished successfully, optionally reporting token usage.
    TurnCompleted { usage: Option<TurnUsage> },
    /// The turn stopped because of a provider or protocol error.
    TurnFailed { error_code: String, message: String },
    /// Forward-compatibility fallback for event types introduced by a newer adapter.
    #[serde(other)]
    Unknown,
}

/// Everything an adapter needs to start one turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnContext {
    /// Thread the turn belongs to.
    pub thread_id: String,
    /// Turn being started.
    pub turn_id: String,
    /// Provider session to resume, when the thread already has one.
    pub provider_session_id: Option<String>,
    /// Prompt and attachments that started the turn.
    pub user_message: UserMessage,
    /// Model selected for this turn.
    pub model: String,
    /// Reasoning effort selected for this turn.
    pub reasoning_effort: Option<String>,
    /// Whether tool execution must pause for approval.
    pub permission_mode: PermissionMode,
    /// Whether the agent may act or only plan.
    pub interaction_mode: InteractionMode,
    /// Working directory the provider process runs in.
    pub cwd: PathBuf,
    /// Extra environment variables for this session's child process only.
    ///
    /// An adapter applies these to the subprocess it spawns, which lets a caller isolate
    /// provider-specific state such as `CLAUDE_CONFIG_DIR` without mutating the host process
    /// environment and leaking it into other sessions.
    pub env: Vec<(String, String)>,
}

/// A live turn as identified by its adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnHandle {
    /// Thread the turn belongs to.
    pub thread_id: String,
    /// Turn identifier.
    pub turn_id: String,
    /// Provider-assigned session identifier, once known.
    pub provider_session_id: Option<String>,
}

/// A message injected into a turn that is already running.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SteerInput {
    /// Text appended to the running turn.
    pub text: String,
    /// Attachment digests carried with the steer input.
    pub attachments: Vec<String>,
}

/// Result of asking an adapter to steer a running turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteerAck {
    /// Whether the adapter accepted the steering input.
    pub accepted: bool,
}

/// Answers to a provider's structured question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserInputAnswers {
    /// One answer per asked question, in question order.
    pub answers: Vec<String>,
}

/// Failure returned by any provider or secret-store operation.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// The provider process could not be started.
    #[error("failed to spawn provider process: {0}")]
    Spawn(String),

    /// The provider sent a frame this adapter could not interpret.
    #[error("provider protocol error: {0}")]
    Protocol(String),

    /// Reading from or writing to the provider transport failed.
    #[error("provider io error: {0}")]
    Io(String),

    /// The turn was cancelled and must not be reported as finished.
    #[error("provider turn was cancelled")]
    Cancelled,

    /// The provider rejected or lost its credentials.
    #[error("provider requires authentication: {0}")]
    AuthRequired(String),

    /// The adapter does not implement the requested operation.
    #[error("provider does not support this operation: {0}")]
    Unsupported(String),

    /// An invariant inside the adapter was violated.
    #[error("provider adapter internal error: {0}")]
    Internal(String),
}

/// Drives one agent provider for a running turn.
///
/// Implementations own their subprocess and stream normalised events through the channel handed to
/// [`ProviderAdapter::start_turn`]. Long-lived work stays inside the adapter; the runtime only
/// supervises the handle and never retries a turn on its own.
#[async_trait]
pub trait ProviderAdapter: Send + Sync {
    /// Stable identifier used in thread and dispatch rows.
    fn provider_id(&self) -> &'static str;

    /// Capability bits negotiated with clients for this provider.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Probe installation and authentication without starting a turn.
    async fn probe_health(&self) -> ProviderHealth;

    /// List the models this provider currently offers.
    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError>;

    /// Start a turn and stream its events to `tx`.
    ///
    /// The returned handle is needed for steering, cancellation and human-in-the-loop responses;
    /// the caller keeps it in memory for the turn's lifetime.
    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: tokio::sync::mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError>;

    /// Inject a message into a running turn.
    async fn steer_turn(
        &self,
        handle: &TurnHandle,
        input: SteerInput,
    ) -> Result<SteerAck, AdapterError>;

    /// Cancel a running turn and release its resources.
    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError>;

    /// Answer a pending approval request raised by the provider.
    async fn respond_approval(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        decision: ApprovalDecision,
    ) -> Result<(), AdapterError>;

    /// Answer a structured question raised by the provider.
    async fn respond_user_input(
        &self,
        handle: &TurnHandle,
        request_id: &str,
        answers: UserInputAnswers,
    ) -> Result<(), AdapterError>;

    /// Fork the named provider session into a new session, returning its identifier.
    ///
    /// An adapter must report unavailability instead of silently reusing the source session, so a
    /// caller can decide whether a branch is safe before it starts a divergent turn.
    async fn fork_session(&self, _session_id: &str) -> Result<String, AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support session forking",
            self.provider_id()
        )))
    }

    /// Rewind the named provider session to a previously recorded checkpoint.
    ///
    /// The checkpoint identifiers are provider-defined; adapters without rewind support report
    /// unavailability rather than leaving a partially applied rollback.
    async fn rewind(&self, _session_id: &str, _checkpoint_id: &str) -> Result<(), AdapterError> {
        Err(AdapterError::Unsupported(format!(
            "{} does not support session rewind",
            self.provider_id()
        )))
    }

    /// Terminate any subprocess this adapter still tracks for the named session.
    ///
    /// The runtime calls this when a provider switch replaces a session and when the host shuts
    /// down, so an adapter that owns a session-scoped child process must release it here. The
    /// default does nothing for adapters whose sessions hold no process state.
    async fn close_session(&self, _session_id: &str) -> Result<(), AdapterError> {
        Ok(())
    }

    /// Terminate completed children that stayed idle past this adapter's configured reap budget.
    ///
    /// Adapters that keep a finished child alive for a resumable session override this so the host
    /// can release it without waiting for an explicit close. Active turns must never be touched.
    /// The default does nothing for adapters that hold no process state of their own.
    async fn reap_idle_processes(&self) {}
}

/// The set of adapters a host can dispatch to.
pub trait ProviderRegistry: Send + Sync {
    /// Resolve an adapter by its stable provider id.
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>>;

    /// Describe every registered provider for the host handshake.
    fn summaries(&self) -> Vec<ProviderSummary>;

    /// Start the registry's background maintenance, which lets each adapter reap its own completed
    /// idle subprocesses on the budget it was configured with.
    ///
    /// A host calls this once while starting; an implementation starts its loops at most once and
    /// leaves turns that are still active alone. Registries without process state keep the default
    /// no-op.
    fn start_maintenance(&self) {}
}

/// Failure returned by a secret backend.
#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    /// The backend is not available on this host.
    #[error("secret backend unavailable: {0}")]
    Unavailable(String),

    /// The backend refused access, for example after a keychain prompt was denied.
    #[error("secret access denied: {0}")]
    Denied(String),

    /// The backend failed for another reason.
    #[error("secret backend error: {0}")]
    Backend(String),
}

/// Host-local credential storage.
///
/// Values are opaque strings so a desktop keychain and a permission-restricted file can implement
/// the same contract. Callers pass their own stable key and never rely on a backend-specific
/// namespace.
#[async_trait]
pub trait SecretStore: Send + Sync {
    /// Read a value, returning `None` when the key has never been written.
    async fn get(&self, key: &str) -> Result<Option<String>, SecretError>;

    /// Write or replace a value.
    async fn set(&self, key: &str, value: &str) -> Result<(), SecretError>;

    /// Remove a value; removing a missing key succeeds.
    async fn delete(&self, key: &str) -> Result<(), SecretError>;
}
