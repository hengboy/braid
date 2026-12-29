//! Turn runtime for one Braid host.
//!
//! The modules below split one responsibility each: [`dispatch_policy`] decides what a submitted
//! message should do, [`supervisor`] owns live provider turns, [`hot_buffer`] bounds their memory
//! footprint, [`event_bus`] fans committed and transient events out to subscribers,
//! [`approval_router`] wakes a turn that waits for a human decision and [`worker`] runs bounded
//! side effects under a lease.

pub mod agent_team_agents;
pub mod agent_team_playbooks;
pub mod agent_team_verification;
pub mod approval_router;
pub mod background_tasks;
pub mod dispatch_policy;
pub mod event_bus;
pub mod handoff;
pub mod hooks;
pub mod hot_buffer;
pub mod orchestrator;
pub mod session_processes;
pub mod subagents;
pub mod supervisor;
pub mod tool_activity;
pub mod worker;

pub use approval_router::ApprovalRouter;
pub use dispatch_policy::{ActiveTurn, DispatchDecision, DispatchRequest, decide};
pub use event_bus::EventBus;
pub use hot_buffer::{ActiveTurnBuffer, HotBufferLimits};
pub use orchestrator::{Runtime, RuntimeHandle, SubmitOrchestratorPlanRequest};
pub use session_processes::SESSION_PROCESS_TAG_ENV;
pub use supervisor::{ActiveRunSupervisor, ReconcileReport};
pub use worker::{EffectHandler, Heartbeat, OutboxWorker};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use braid_protocol::domain::{Turn, TurnStatus};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::TextGenerationSource;

use crate::ports::{
    CheckpointDeletion, CheckpointRequest, CheckpointRestoreOutcome, CheckpointRestoreRequest,
    ForgeReadPort, GitWorkspacePort, NormalizedAgentEvent, PortError, PullRequestPort,
    QuickActionRunnerPort, QuickActionSpawnRequest, WorkspaceCommitOutcome, WorkspaceCommitRequest,
    WorkspacePushOutcome, WorkspacePushRequest, WorkspaceWatcherPort, WorktreeCheckout,
    WorktreeFinishOutcome, WorktreeFinishRequest, WorktreeMergeOutcome, WorktreeMergeRequest,
    WorktreeReopenOutcome, WorktreeReopenRequest, WorktreeRequest,
};

/// Externally owned capabilities the runtime invokes on behalf of a command.
///
/// Git worktree operations, workspace watching, Quick Action terminals and pull request discovery
/// live outside the core crate, so the host injects them once at startup. A host without those
/// capabilities uses [`RuntimePorts::default`], whose Git operations report unavailability, whose
/// watcher is a no-op and whose pull request sync returns an empty stack.
#[derive(Clone)]
pub struct RuntimePorts {
    /// Isolated worktrees and checkpoint snapshots.
    pub git: Arc<dyn GitWorkspacePort>,
    /// File watching for active workspaces.
    pub watcher: Arc<dyn WorkspaceWatcherPort>,
    /// Terminal sessions backing repository Quick Actions.
    pub quick_action: Arc<dyn QuickActionRunnerPort>,
    /// Read-only pull request stacks above a thread's branch.
    pub pull_request: Arc<dyn PullRequestPort>,
    /// Read-only open pull requests and issues of a project.
    pub forge: Arc<dyn ForgeReadPort>,
}

impl Default for RuntimePorts {
    fn default() -> Self {
        let ports = Arc::new(UnavailablePorts);
        Self {
            git: ports.clone(),
            watcher: ports.clone(),
            quick_action: ports.clone(),
            pull_request: ports.clone(),
            forge: ports,
        }
    }
}

/// Stand-in ports for a host that cannot reach Git, the filesystem watcher or a terminal engine.
///
/// Watching and pull request discovery are harmless to skip, while a Git or Quick Action request
/// fails with the wire code a client already understands instead of silently pretending to
/// succeed.
struct UnavailablePorts;

impl UnavailablePorts {
    fn git_unavailable() -> PortError {
        PortError::new(
            ErrorCode::GitUnavailable,
            "this host does not provide Git workspace operations",
        )
    }
}

#[async_trait]
impl GitWorkspacePort for UnavailablePorts {
    async fn create_worktree(
        &self,
        _request: WorktreeRequest,
    ) -> Result<WorktreeCheckout, PortError> {
        Err(Self::git_unavailable())
    }

    async fn remove_worktree(
        &self,
        _project_id: &str,
        _worktree_path: &Path,
        _force: bool,
    ) -> Result<(), PortError> {
        Err(Self::git_unavailable())
    }

    async fn reopen_worktree(
        &self,
        _request: WorktreeReopenRequest,
    ) -> Result<WorktreeReopenOutcome, PortError> {
        Err(Self::git_unavailable())
    }

    async fn ensure_worktree_locked(
        &self,
        _project_id: &str,
        _worktree_path: &Path,
        _reason: &str,
    ) -> Result<(), PortError> {
        // A host without Git cannot have created a managed checkout, so there is nothing to lock.
        Ok(())
    }

    async fn merge_worktree(
        &self,
        _request: WorktreeMergeRequest,
    ) -> Result<WorktreeMergeOutcome, PortError> {
        Err(Self::git_unavailable())
    }

    async fn finish_worktree(
        &self,
        _request: WorktreeFinishRequest,
    ) -> Result<WorktreeFinishOutcome, PortError> {
        Err(Self::git_unavailable())
    }

    async fn commit_workspace(
        &self,
        _request: WorkspaceCommitRequest,
    ) -> Result<WorkspaceCommitOutcome, PortError> {
        Err(Self::git_unavailable())
    }

    async fn push_workspace(
        &self,
        _request: WorkspacePushRequest,
    ) -> Result<WorkspacePushOutcome, PortError> {
        Err(Self::git_unavailable())
    }

    async fn create_checkpoint(
        &self,
        _request: CheckpointRequest,
    ) -> Result<crate::ports::CheckpointSnapshot, PortError> {
        Err(Self::git_unavailable())
    }

    async fn restore_checkpoint(
        &self,
        _request: CheckpointRestoreRequest,
    ) -> Result<CheckpointRestoreOutcome, PortError> {
        Err(Self::git_unavailable())
    }

    async fn delete_checkpoint(&self, _request: CheckpointDeletion) -> Result<(), PortError> {
        Err(Self::git_unavailable())
    }
}

#[async_trait]
impl WorkspaceWatcherPort for UnavailablePorts {
    async fn watch(&self, _workspace_id: &str, _path: &Path) -> Result<(), PortError> {
        Ok(())
    }

    async fn unwatch(&self, _workspace_id: &str) -> Result<(), PortError> {
        Ok(())
    }

    async fn touch(&self, _workspace_id: &str) -> Result<(), PortError> {
        Ok(())
    }
}

#[async_trait]
impl QuickActionRunnerPort for UnavailablePorts {
    async fn spawn_action(&self, _request: QuickActionSpawnRequest) -> Result<String, PortError> {
        Err(PortError::new(
            ErrorCode::Unsupported,
            "this host does not provide a Quick Action terminal engine",
        ))
    }

    async fn close_session(&self, _session_id: &str) -> Result<(), PortError> {
        Ok(())
    }

    async fn has_running_pty(&self, _workspace_id: &str) -> Result<bool, PortError> {
        Ok(false)
    }

    async fn purge_exited_for_workspace(&self, _workspace_id: &str) -> Result<(), PortError> {
        Ok(())
    }
}

/// A host without forge support reports an empty stack instead of an error.
impl PullRequestPort for UnavailablePorts {}

/// A host without forge support reports every project itself as unavailable.
impl ForgeReadPort for UnavailablePorts {}

/// Inputs needed to generate a portable cross-provider handoff inside a turn worker.
///
/// The plan is captured from committed state before the provider switch transaction rewrites
/// `proj_threads.provider`, so the previous provider is never lost.
#[derive(Clone, Debug)]
pub struct HandoffPlan {
    /// Provider the conversation was running on before the switch.
    pub previous_provider: String,
    /// Provider the next turn runs on.
    pub next_provider: String,
    /// Recent completed turns the summary is built from.
    pub completed_turns: Vec<Turn>,
    /// Bound on the fast-model generation call.
    pub timeout: Duration,
}

/// A generated handoff result settled back to the actor for its activity card transaction.
#[derive(Clone, Debug)]
pub struct SettledHandoff {
    /// Thread that owns the handoff activity card.
    pub thread_id: String,
    /// Turn the card belongs to.
    pub turn_id: String,
    /// Worker generation the handoff was generated for.
    pub generation: u64,
    /// Provider the conversation moved away from.
    pub previous_provider: String,
    /// Provider the conversation moved to.
    pub next_provider: String,
    /// Generated or locally derived summary text.
    pub summary: String,
    /// Whether the summary came from the fast model or deterministic local fallback.
    pub source: TextGenerationSource,
}

/// Receives normalised agent events for persistence and fan-out.
///
/// The runtime never decides what an event means for persisted state; it hands the event to this
/// sink, which is owned by the serial command path.
#[async_trait]
pub trait RuntimeSink: Send + Sync {
    /// Consume one event of the named turn.
    async fn agent_event(&self, turn_id: String, event: NormalizedAgentEvent);

    /// Ask the actor to commit the handoff activity card of a generated handoff.
    ///
    /// Returns whether the card was accepted: the turn must still be nonterminal and carry the
    /// same worker generation. A sink without an actor accepts the card.
    async fn settle_handoff(&self, _handoff: SettledHandoff) -> bool {
        true
    }

    /// Notify the actor that a supervised turn slot was released.
    ///
    /// A thread whose idle, unheld queue was waiting for the slot to clear can then dispatch its
    /// oldest queued turn. A sink without an actor ignores the notice.
    async fn turn_slot_released(&self, _thread_id: String) {}

    /// Consume one event streamed by an Agent Team worker.
    ///
    /// A sink without an actor ignores the event instead of persisting it out of order.
    async fn agent_team_agent_event(&self, _worker_id: String, _event: NormalizedAgentEvent) {}

    /// Notify the actor that an Agent Team worker released its scheduler slot.
    ///
    /// The actor can then promote the oldest queued worker of the parent thread. A sink without
    /// an actor ignores the notice.
    async fn agent_team_slot_released(&self, _parent_thread_id: String, _worker_id: String) {}
}

/// Parse a persisted turn status without a JSON decode on the streaming path.
pub(crate) fn parse_turn_status(raw: &str) -> TurnStatus {
    match raw {
        "queued" => TurnStatus::Queued,
        "preparing" => TurnStatus::Preparing,
        "running" => TurnStatus::Running,
        "waiting_approval" => TurnStatus::WaitingApproval,
        "completed" => TurnStatus::Completed,
        "interrupted" => TurnStatus::Interrupted,
        "failed" => TurnStatus::Failed,
        "cancelled" => TurnStatus::Cancelled,
        _ => TurnStatus::Unknown,
    }
}

/// Host endpoint and credential injected into provider children for the `braid` CLI.
#[derive(Clone, Debug)]
pub struct HostCliEnv {
    pub host_url: String,
    pub token: String,
}

/// Tunables shared by every runtime component.
#[derive(Clone)]
pub struct RuntimeConfig {
    /// Broadcast capacity for committed events.
    pub event_bus_capacity: usize,
    /// Memory and checkpoint budgets of a turn's hot buffer.
    pub hot_buffer_limits: HotBufferLimits,
    /// Depth of the inbound command channel.
    pub command_capacity: usize,
    /// Largest number of startup-resumed turns dispatched to providers at once.
    pub resume_max_concurrency: usize,
    /// Largest number of interrupted turns one startup pass resumes.
    ///
    /// A turn beyond the budget keeps its terminal `interrupted` state so the operator decides
    /// when to restart it instead of the host starting every thread at once.
    pub resume_budget: usize,
    /// Spacing of the background outbox poll.
    pub outbox_poll_interval: Duration,
    /// Spacing of the background storage maintenance pass.
    pub maintenance_interval: Duration,
    /// Age in days after which non-activity, non-streaming events are pruned; `0` disables.
    pub events_retention_days: u64,
    /// Upper bound on exclusive provider subprocesses; `0` means unlimited.
    pub max_provider_processes: u64,
    /// Largest single file a checkpoint snapshot may include.
    pub checkpoint_max_file_bytes: u64,
    /// Largest number of untracked files a checkpoint snapshot may include.
    pub checkpoint_max_untracked: u64,
    /// Number of turn checkpoints a thread keeps before age-based collection.
    pub checkpoint_max_count: u64,
    /// Age in days after which a checkpoint beyond the retention count becomes collectable.
    pub checkpoint_max_age_days: u64,
    /// File holding the operator's trusted Quick Action digests.
    pub trust_store_path: PathBuf,
    /// Stable host identity written into every hook envelope.
    pub host_id: Option<String>,
    /// Host data directory used as the `host` hook working directory.
    pub data_dir: PathBuf,
    /// Host-level external hooks loaded from `<data dir>/hooks.toml`.
    pub hooks: Vec<hooks::HookSpec>,
    /// Upper bound on one fast-model short-text generation call.
    pub lightweight_generation_timeout: Duration,
    /// Shared endpoint/credential set after the listener binds, injected into provider children.
    pub cli_env: Option<Arc<std::sync::RwLock<Option<HostCliEnv>>>>,
    /// Proxy environment pointing provider children and hooks at the host relay.
    pub proxy_env: crate::proxy::ProxyEnv,
    /// Live gate deciding whether plugin-contributed commands are enabled.
    pub plugin_gate: Arc<dyn crate::ports::PluginRuntimeGate>,
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeConfig")
            .field("event_bus_capacity", &self.event_bus_capacity)
            .field("hot_buffer_limits", &self.hot_buffer_limits)
            .field("command_capacity", &self.command_capacity)
            .field("resume_max_concurrency", &self.resume_max_concurrency)
            .field("resume_budget", &self.resume_budget)
            .field("outbox_poll_interval", &self.outbox_poll_interval)
            .field("maintenance_interval", &self.maintenance_interval)
            .field("events_retention_days", &self.events_retention_days)
            .field("max_provider_processes", &self.max_provider_processes)
            .field("checkpoint_max_file_bytes", &self.checkpoint_max_file_bytes)
            .field("checkpoint_max_untracked", &self.checkpoint_max_untracked)
            .field("checkpoint_max_count", &self.checkpoint_max_count)
            .field("checkpoint_max_age_days", &self.checkpoint_max_age_days)
            .field("trust_store_path", &self.trust_store_path)
            .field("host_id", &self.host_id)
            .field("data_dir", &self.data_dir)
            .field("hooks", &self.hooks)
            .field(
                "lightweight_generation_timeout",
                &self.lightweight_generation_timeout,
            )
            .field("cli_env", &self.cli_env)
            .field("proxy_env", &self.proxy_env)
            .field("plugin_gate", &"<plugin gate>")
            .finish()
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            event_bus_capacity: 4096,
            hot_buffer_limits: HotBufferLimits::default(),
            command_capacity: 256,
            resume_max_concurrency: 2,
            resume_budget: 10,
            outbox_poll_interval: Duration::from_secs(1),
            maintenance_interval: Duration::from_secs(300),
            events_retention_days: 30,
            max_provider_processes: 0,
            checkpoint_max_file_bytes: 10 * 1024 * 1024,
            checkpoint_max_untracked: 5_000,
            checkpoint_max_count: 50,
            // The runtime keeps a checkpoint beyond the count cap for a seven-day retention window,
            // so a burst of turns is never pruned while the operator may still restore it. A host
            // that loads its own configuration supplies the configured retention window instead.
            checkpoint_max_age_days: 7,
            // Trust records live beside the rest of the host state, so a host that never supplies a
            // path still keeps them under the data directory.
            trust_store_path: crate::storage::default_data_dir().join("trusted_actions.json"),
            // A test runtime that never configures hooks keeps an empty list, so it can never run
            // a command from the operator's real data directory.
            host_id: None,
            data_dir: crate::storage::default_data_dir(),
            hooks: Vec::new(),
            // Short generated text must never hold a command or effect open indefinitely, so the
            // default budget falls back to local text after fifteen seconds.
            lightweight_generation_timeout: Duration::from_secs(15),
            cli_env: None,
            proxy_env: crate::proxy::ProxyEnv::default(),
            plugin_gate: Arc::new(crate::ports::AllowAllPluginsGate),
        }
    }
}
