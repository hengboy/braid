//! Session lifecycle hooks: versioned event envelopes and host-level command hooks.
//!
//! A hook observes a committed lifecycle event; it never owns a state transition. The serial actor
//! derives one envelope per event and enqueues a `run_hook` effect inside the same transaction, so
//! a hook can never run before its event is durable. Execution happens on a dedicated outbox
//! worker, which keeps a slow or failing command away from the actor and from checkpoint and
//! pull-request effects.

use crate::sync::{MutexRecovery, RwLockRecovery};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_protocol::domain::{
    ApprovalKind, BackgroundTaskStatus, ServerEvent, ThreadStatus, TurnOrigin, TurnStatus,
    WorkspaceStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::error::CoreError;
use crate::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use crate::storage::Storage;

/// Version of the JSON envelope written to a hook's standard input.
pub const HOOK_VERSION: &str = "braid.hook.v1";

/// File name of the host-level hook configuration inside the data directory.
pub const HOOKS_FILE_NAME: &str = "hooks.toml";

/// Path of `<data dir>/hooks.toml`, the single source of host-level command hooks.
pub fn hooks_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HOOKS_FILE_NAME)
}

/// Only this many host-level hooks are accepted.
pub const MAX_HOOKS: usize = 32;

/// Longest hook id accepted in a hooks document or replacement spec list.
const MAX_HOOK_ID_LEN: usize = 64;

/// Longest command, argument or environment value a hook may carry.
const MAX_TEXT_BYTES: usize = 4096;

/// Most arguments one hook may declare.
const MAX_ARGS: usize = 64;

/// Most environment entries one hook may declare.
const MAX_ENV: usize = 64;

/// Default and maximum execution budget of one hook command.
pub const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 10;
pub const MAX_HOOK_TIMEOUT_SECS: u64 = 60;

/// Bytes of standard output or error kept for logging.
const MAX_CAPTURED_OUTPUT: usize = 64 * 1024;

/// Retry budget of one hook delivery.
const HOOK_RETRIES: u32 = 2;

/// Thread states remembered for status-change detection.
const TRACKER_CAPACITY: usize = 4096;

/// Capacity of the in-process hook-event broadcast channel.
const EVENT_SUBSCRIBER_CAPACITY: usize = 1024;

/// One lifecycle point a host-level hook may subscribe to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HookEventKind {
    #[serde(rename = "thread.started")]
    ThreadStarted,
    #[serde(rename = "thread.idle")]
    ThreadIdle,
    #[serde(rename = "thread.archived")]
    ThreadArchived,
    #[serde(rename = "thread.deleted")]
    ThreadDeleted,
    #[serde(rename = "thread.status_changed")]
    ThreadStatusChanged,
    #[serde(rename = "prompt.submitted")]
    PromptSubmitted,
    #[serde(rename = "turn.started")]
    TurnStarted,
    #[serde(rename = "turn.ended")]
    TurnEnded,
    #[serde(rename = "approval.waiting")]
    ApprovalWaiting,
    #[serde(rename = "approval.resolved")]
    ApprovalResolved,
    #[serde(rename = "question.waiting")]
    QuestionWaiting,
    #[serde(rename = "question.resolved")]
    QuestionResolved,
    #[serde(rename = "action_approval.waiting")]
    ActionApprovalWaiting,
    #[serde(rename = "action_approval.resolved")]
    ActionApprovalResolved,
    #[serde(rename = "auth.required")]
    AuthRequired,
    #[serde(rename = "changes.committed")]
    ChangesCommitted,
    #[serde(rename = "changes.pushed")]
    ChangesPushed,
    #[serde(rename = "thread.renamed")]
    ThreadRenamed,
    #[serde(rename = "project.deleted")]
    ProjectDeleted,
    #[serde(rename = "workspace.updated")]
    WorkspaceUpdated,
    #[serde(rename = "checkpoint.created")]
    CheckpointCreated,
    #[serde(rename = "checkpoint.restored")]
    CheckpointRestored,
    #[serde(rename = "pull_requests.updated")]
    PullRequestsUpdated,
    #[serde(rename = "queue.changed")]
    QueueChanged,
    #[serde(rename = "subagent.started")]
    SubagentStarted,
    #[serde(rename = "subagent.completed")]
    SubagentCompleted,
    #[serde(rename = "providers.updated")]
    ProvidersUpdated,
    #[serde(rename = "remote_hosts.updated")]
    RemoteHostsUpdated,
    #[serde(rename = "browser.session_opened_by_agent")]
    BrowserSessionOpenedByAgent,
    #[serde(rename = "background_task.started")]
    BackgroundTaskStarted,
    #[serde(rename = "background_task.finished")]
    BackgroundTaskFinished,
    #[serde(rename = "browser_approval.waiting")]
    BrowserApprovalWaiting,
    #[serde(rename = "browser_approval.resolved")]
    BrowserApprovalResolved,
    #[serde(rename = "agent_team.guardrail_blocked")]
    AgentTeamGuardrailBlocked,
}

impl HookEventKind {
    /// Every event this build accepts in `hooks.toml`.
    pub const ALL: [HookEventKind; 34] = [
        Self::ThreadStarted,
        Self::ThreadIdle,
        Self::ThreadArchived,
        Self::ThreadDeleted,
        Self::ThreadStatusChanged,
        Self::PromptSubmitted,
        Self::TurnStarted,
        Self::TurnEnded,
        Self::ApprovalWaiting,
        Self::ApprovalResolved,
        Self::QuestionWaiting,
        Self::QuestionResolved,
        Self::ActionApprovalWaiting,
        Self::ActionApprovalResolved,
        Self::AuthRequired,
        Self::ChangesCommitted,
        Self::ChangesPushed,
        Self::ThreadRenamed,
        Self::ProjectDeleted,
        Self::WorkspaceUpdated,
        Self::CheckpointCreated,
        Self::CheckpointRestored,
        Self::PullRequestsUpdated,
        Self::QueueChanged,
        Self::SubagentStarted,
        Self::SubagentCompleted,
        Self::ProvidersUpdated,
        Self::RemoteHostsUpdated,
        Self::BrowserSessionOpenedByAgent,
        Self::BackgroundTaskStarted,
        Self::BackgroundTaskFinished,
        Self::BrowserApprovalWaiting,
        Self::BrowserApprovalResolved,
        Self::AgentTeamGuardrailBlocked,
    ];

    /// Canonical dotted name used in configuration and payloads.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThreadStarted => "thread.started",
            Self::ThreadIdle => "thread.idle",
            Self::ThreadArchived => "thread.archived",
            Self::ThreadDeleted => "thread.deleted",
            Self::ThreadStatusChanged => "thread.status_changed",
            Self::PromptSubmitted => "prompt.submitted",
            Self::TurnStarted => "turn.started",
            Self::TurnEnded => "turn.ended",
            Self::ApprovalWaiting => "approval.waiting",
            Self::ApprovalResolved => "approval.resolved",
            Self::QuestionWaiting => "question.waiting",
            Self::QuestionResolved => "question.resolved",
            Self::ActionApprovalWaiting => "action_approval.waiting",
            Self::ActionApprovalResolved => "action_approval.resolved",
            Self::AuthRequired => "auth.required",
            Self::ChangesCommitted => "changes.committed",
            Self::ChangesPushed => "changes.pushed",
            Self::ThreadRenamed => "thread.renamed",
            Self::ProjectDeleted => "project.deleted",
            Self::WorkspaceUpdated => "workspace.updated",
            Self::CheckpointCreated => "checkpoint.created",
            Self::CheckpointRestored => "checkpoint.restored",
            Self::PullRequestsUpdated => "pull_requests.updated",
            Self::QueueChanged => "queue.changed",
            Self::SubagentStarted => "subagent.started",
            Self::SubagentCompleted => "subagent.completed",
            Self::ProvidersUpdated => "providers.updated",
            Self::RemoteHostsUpdated => "remote_hosts.updated",
            Self::BrowserSessionOpenedByAgent => "browser.session_opened_by_agent",
            Self::BackgroundTaskStarted => "background_task.started",
            Self::BackgroundTaskFinished => "background_task.finished",
            Self::BrowserApprovalWaiting => "browser_approval.waiting",
            Self::BrowserApprovalResolved => "browser_approval.resolved",
            Self::AgentTeamGuardrailBlocked => "agent_team.guardrail_blocked",
        }
    }

    /// Namespace segment before the first dot, shared by wildcard patterns such as `turn.*`.
    pub fn namespace(self) -> &'static str {
        self.as_str()
            .split_once('.')
            .map(|(namespace, _)| namespace)
            .unwrap_or(self.as_str())
    }
}

/// One `hooks.toml` event selector: an exact event name or a `<namespace>.*` wildcard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookEventPattern {
    /// One concrete event name.
    Exact(HookEventKind),
    /// Every event of one known namespace, written `<namespace>.*`.
    Namespace(String),
}

impl HookEventPattern {
    /// Parse one event selector, rejecting unknown events and malformed wildcards.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("event must not be empty".to_owned());
        }
        if let Some(namespace) = text.strip_suffix(".*") {
            if namespace.is_empty()
                || namespace.contains('*')
                || namespace.contains('?')
                || namespace.contains('.')
            {
                return Err(format!(
                    "event pattern `{text}` is not valid; wildcards are `<namespace>.*` over a \
                     known event namespace"
                ));
            }
            if !HookEventKind::ALL
                .iter()
                .any(|kind| kind.namespace() == namespace)
            {
                return Err(format!(
                    "event pattern `{text}` uses unknown event namespace `{namespace}`"
                ));
            }
            return Ok(Self::Namespace(namespace.to_owned()));
        }
        if text.contains('*') || text.contains('?') {
            return Err(format!(
                "event pattern `{text}` is not valid; wildcards are `<namespace>.*` over a known \
                 event namespace"
            ));
        }
        HookEventKind::ALL
            .iter()
            .copied()
            .find(|kind| kind.as_str() == text)
            .map(Self::Exact)
            .ok_or_else(|| format!("unknown hook event `{text}`"))
    }

    /// Whether this selector accepts one concrete event.
    pub fn matches(&self, kind: HookEventKind) -> bool {
        match self {
            Self::Exact(expected) => *expected == kind,
            Self::Namespace(namespace) => kind.namespace() == namespace,
        }
    }

    /// Canonical selector text used in configuration and list output.
    pub fn as_str(&self) -> String {
        match self {
            Self::Exact(kind) => kind.as_str().to_owned(),
            Self::Namespace(namespace) => format!("{namespace}.*"),
        }
    }
}

impl std::fmt::Display for HookEventPattern {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.as_str())
    }
}

impl From<HookEventKind> for HookEventPattern {
    fn from(kind: HookEventKind) -> Self {
        Self::Exact(kind)
    }
}

/// Per-hook match conditions from the optional `when` (or `filter`) table.
///
/// Every configured condition must hold. An empty condition table accepts every event selected
/// by the hook's event pattern, so an old `hooks.toml` without `when` behaves unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookCondition {
    pub outcome: Option<String>,
    pub status: Option<String>,
    pub provider: Option<String>,
    pub workspace_id: Option<String>,
    pub workspace_id_contains: Option<String>,
    pub thread_id: Option<String>,
    pub origin: Option<String>,
}

impl HookCondition {
    /// Whether no condition is configured.
    pub fn is_empty(&self) -> bool {
        self.outcome.is_none()
            && self.status.is_none()
            && self.provider.is_none()
            && self.workspace_id.is_none()
            && self.workspace_id_contains.is_none()
            && self.thread_id.is_none()
            && self.origin.is_none()
    }

    /// Whether every configured condition is satisfied by one hook event.
    ///
    /// `status` and `outcome` stay interchangeable for backwards compatibility, and every field
    /// looks through the real derived payload wrapper (`thread`, `workspace`, `turn`, `approval`,
    /// `run`, `task`, `session`) instead of assuming a flat object.
    pub fn matches(&self, event: &HookEvent) -> bool {
        let data = &event.data;
        if let Some(expected) = self.outcome.as_deref()
            && !matches_any(data, STATUS_PATHS, expected)
        {
            return false;
        }
        if let Some(expected) = self.status.as_deref()
            && !matches_any(data, STATUS_PATHS, expected)
        {
            return false;
        }
        if let Some(expected) = self.provider.as_deref()
            && !matches_any(data, PROVIDER_PATHS, expected)
        {
            return false;
        }
        if let Some(expected) = self.workspace_id.as_deref()
            && !matches_any(data, WORKSPACE_ID_PATHS, expected)
        {
            return false;
        }
        if let Some(needle) = self.workspace_id_contains.as_deref()
            && !contains_any(data, WORKSPACE_ID_PATHS, needle)
        {
            return false;
        }
        if let Some(expected) = self.thread_id.as_deref()
            && event.thread_id.as_deref() != Some(expected)
            && !matches_any(data, THREAD_ID_PATHS, expected)
        {
            return false;
        }
        if let Some(expected) = self.origin.as_deref()
            && !matches_any(data, ORIGIN_PATHS, expected)
        {
            return false;
        }
        true
    }

    /// Compact `key=value` rendering for `braid hooks list` and test output.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(value) = &self.outcome {
            parts.push(format!("outcome={value}"));
        }
        if let Some(value) = &self.status {
            parts.push(format!("status={value}"));
        }
        if let Some(value) = &self.provider {
            parts.push(format!("provider={value}"));
        }
        if let Some(value) = &self.workspace_id {
            parts.push(format!("workspace_id={value}"));
        }
        if let Some(value) = &self.workspace_id_contains {
            parts.push(format!("workspace_id_contains={value}"));
        }
        if let Some(value) = &self.thread_id {
            parts.push(format!("thread_id={value}"));
        }
        if let Some(value) = &self.origin {
            parts.push(format!("origin={value}"));
        }
        parts.join(",")
    }
}

/// Candidate JSON paths for a status-like condition (`status` or `outcome`).
///
/// `status` and `outcome` remain interchangeable: either key accepts the other field too, so an old
/// `when = { outcome = "completed" }` keeps matching `turn.ended`. Each derived payload wraps its
/// lifecycle state under its own object (`thread`, `workspace`, `turn`, `approval`, `run`, `task`,
/// `session`) or reports a transition as `to`; `approval.decision.outcome` and
/// `decision.outcome` cover resolved approvals and questions. `from` is deliberately not a
/// candidate: conditions filter on the resulting state, not the previous one.
const STATUS_PATHS: &[&[&str]] = &[
    &["status"],
    &["outcome"],
    &["to"],
    &["thread", "status"],
    &["turn", "status"],
    &["workspace", "status"],
    &["approval", "status"],
    &["approval", "decision", "outcome"],
    &["decision", "outcome"],
    &["run", "status"],
    &["task", "status"],
    &["session", "status"],
];

/// Candidate JSON paths for `provider`.
///
/// `Turn` and `Thread` carry the provider flat or nested; `SubagentRun` nests it under `run`.
/// `BackgroundTaskSummary` currently has no provider field, so `task.provider` only matches if a
/// future payload actually carries one and is never fabricated.
const PROVIDER_PATHS: &[&[&str]] = &[
    &["provider"],
    &["turn", "provider"],
    &["thread", "provider"],
    &["run", "provider"],
    &["task", "provider"],
];

/// Candidate JSON paths for `workspace_id` and `workspace_id_contains`.
///
/// `Turn` has no workspace id, so there is no `turn.workspace_id` candidate. Thread, workspace,
/// action-approval and background-task payloads are covered where the host actually emits them.
const WORKSPACE_ID_PATHS: &[&[&str]] = &[
    &["workspace_id"],
    &["thread", "workspace_id"],
    &["workspace", "workspace_id"],
    &["approval", "workspace_id"],
    &["task", "workspace_id"],
];

/// Candidate JSON paths for `thread_id` when the envelope itself does not carry it.
const THREAD_ID_PATHS: &[&[&str]] = &[
    &["thread_id"],
    &["thread", "thread_id"],
    &["turn", "thread_id"],
    &["approval", "thread_id"],
    &["checkpoint", "thread_id"],
    &["run", "thread_id"],
    &["task", "thread_id"],
    &["session", "thread_id"],
];

/// Candidate JSON paths for `origin` (a flat `Turn` or a `turn.ended` wrapper).
const ORIGIN_PATHS: &[&[&str]] = &[&["origin"], &["turn", "origin"]];

fn json_string<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str()
}

fn matches_any(value: &Value, paths: &[&[&str]], expected: &str) -> bool {
    paths
        .iter()
        .any(|path| json_string(value, path) == Some(expected))
}

fn contains_any(value: &Value, paths: &[&[&str]], needle: &str) -> bool {
    paths
        .iter()
        .any(|path| json_string(value, path).is_some_and(|found| found.contains(needle)))
}

/// One entry of the read-only hook event catalog shown by `braid hooks events`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookEventCatalogEntry {
    pub kind: HookEventKind,
    /// Where the host observes the event: `committed`, `detached` or `direct`.
    pub source: &'static str,
    pub description: &'static str,
}

/// Every admitted hook event with its source and a one-line description.
pub const EVENT_CATALOG: [HookEventCatalogEntry; 34] = [
    HookEventCatalogEntry {
        kind: HookEventKind::ThreadStarted,
        source: "committed",
        description: "A thread was created",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ThreadIdle,
        source: "committed",
        description: "A thread returned to idle after a run",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ThreadArchived,
        source: "committed",
        description: "A thread was archived",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ThreadDeleted,
        source: "committed",
        description: "A thread was deleted",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ThreadStatusChanged,
        source: "committed",
        description: "A thread changed status",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::PromptSubmitted,
        source: "committed",
        description: "A user prompt was queued or started",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::TurnStarted,
        source: "committed",
        description: "A turn started running",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::TurnEnded,
        source: "committed",
        description: "A turn reached a terminal status",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ApprovalWaiting,
        source: "committed",
        description: "A tool approval is waiting for a human",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ApprovalResolved,
        source: "committed",
        description: "A tool approval was resolved",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::QuestionWaiting,
        source: "committed",
        description: "A structured question is waiting for a human",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::QuestionResolved,
        source: "committed",
        description: "A structured question was resolved",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ActionApprovalWaiting,
        source: "committed",
        description: "A Quick Action approval is waiting for a human",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ActionApprovalResolved,
        source: "committed",
        description: "A Quick Action approval was resolved",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::AuthRequired,
        source: "committed",
        description: "A provider requires authentication",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ChangesCommitted,
        source: "detached",
        description: "A session checkout commit was observed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ChangesPushed,
        source: "detached",
        description: "A session checkout push was observed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ThreadRenamed,
        source: "committed",
        description: "A thread was renamed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ProjectDeleted,
        source: "committed",
        description: "A project was deleted",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::WorkspaceUpdated,
        source: "committed",
        description: "A workspace changed state",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::CheckpointCreated,
        source: "committed",
        description: "A checkpoint was created",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::CheckpointRestored,
        source: "committed",
        description: "A checkpoint was restored",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::PullRequestsUpdated,
        source: "committed",
        description: "Pull-request state changed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::QueueChanged,
        source: "committed",
        description: "A thread queue changed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::SubagentStarted,
        source: "committed",
        description: "A subagent run started",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::SubagentCompleted,
        source: "committed",
        description: "A subagent run completed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::ProvidersUpdated,
        source: "direct",
        description: "The provider catalog changed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::RemoteHostsUpdated,
        source: "direct",
        description: "The federated host list changed",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::BrowserSessionOpenedByAgent,
        source: "direct",
        description: "An agent opened a browser session",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::BackgroundTaskStarted,
        source: "committed",
        description: "A background task started running",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::BackgroundTaskFinished,
        source: "committed",
        description: "A background task reached a terminal status",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::BrowserApprovalWaiting,
        source: "direct",
        description: "A browser action approval is waiting for a human",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::BrowserApprovalResolved,
        source: "direct",
        description: "A browser action approval was resolved",
    },
    HookEventCatalogEntry {
        kind: HookEventKind::AgentTeamGuardrailBlocked,
        source: "committed",
        description: "A collaborator write was blocked by a guardrail",
    },
];

/// One versioned event written to a hook's standard input.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HookEvent {
    pub hook_version: String,
    pub event: HookEventKind,
    pub event_id: String,
    pub occurred_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub data: Value,
}

/// Directory one hook command runs in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookCwd {
    /// The host data directory.
    Host,
    /// The thread's workspace checkout, falling back to the data directory.
    Thread,
    /// An absolute path supplied by the operator.
    Path(PathBuf),
}

/// One validated host-level hook.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookSpec {
    pub id: String,
    pub event: HookEventPattern,
    pub when: HookCondition,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: HookCwd,
    pub timeout: Duration,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
}

impl HookSpec {
    /// Whether this enabled hook subscribes to and accepts one concrete hook event.
    pub fn matches(&self, event: &HookEvent) -> bool {
        self.enabled && self.event.matches(event.event) && self.when.matches(event)
    }
}

/// One recent hook delivery read from the outbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookRunRecord {
    pub hook_id: String,
    pub event: String,
    pub event_id: String,
    pub status: String,
    pub retry_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Outcome of one external command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookOutcome {
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub duration: Duration,
}

impl HookOutcome {
    /// Whether the command exited successfully.
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }
}

/// Shared publisher for events that originate outside the serial actor.
///
/// The provider-catalog forwarder, the remote-host list and the browser service publish directly
/// instead of committing through the actor. They hand each event here so the wire frame, hook
/// derivation, external `run_hook` enqueueing and built-in subscriber publication all pass through
/// the single hook registry.
#[async_trait]
pub trait ObserverEventPublisher: Send + Sync {
    /// Publish one directly sourced event on `stream_id`.
    async fn publish_observer_event(&self, stream_id: &str, event: ServerEvent);
}

/// Configured hooks, the in-memory transition tracker and the built-in event stream.
pub struct HookRegistry {
    specs: RwLock<Vec<HookSpec>>,
    host_id: Option<String>,
    data_dir: PathBuf,
    tracker: Mutex<HookTracker>,
    /// Serializes a command's derive-to-commit tracker transaction with detached derivations.
    tracker_gate: Arc<tokio::sync::Mutex<()>>,
    /// Serializes file-backed hot reloads so the file and active specs never diverge.
    reload_lock: Mutex<()>,
    events: tokio::sync::broadcast::Sender<HookEvent>,
    proxy_env: crate::proxy::ProxyEnv,
}

impl HookRegistry {
    /// Build a registry around the host configuration.
    pub fn new(specs: Vec<HookSpec>, host_id: Option<String>, data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            specs: RwLock::new(specs),
            host_id,
            data_dir,
            tracker: Mutex::new(HookTracker::default()),
            tracker_gate: Arc::new(tokio::sync::Mutex::new(())),
            reload_lock: Mutex::new(()),
            events: tokio::sync::broadcast::channel(EVENT_SUBSCRIBER_CAPACITY).0,
            proxy_env: crate::proxy::ProxyEnv::default(),
        })
    }

    /// Overlay the host proxy environment onto every hook command.
    pub fn with_proxy_env(mut self: Arc<Self>, proxy_env: crate::proxy::ProxyEnv) -> Arc<Self> {
        if let Some(inner) = Arc::get_mut(&mut self) {
            inner.proxy_env = proxy_env;
            self
        } else {
            let specs = self.specs();
            Arc::new(Self {
                specs: RwLock::new(specs),
                host_id: self.host_id.clone(),
                data_dir: self.data_dir.clone(),
                tracker: Mutex::new(HookTracker::default()),
                tracker_gate: Arc::new(tokio::sync::Mutex::new(())),
                reload_lock: Mutex::new(()),
                events: tokio::sync::broadcast::channel(EVENT_SUBSCRIBER_CAPACITY).0,
                proxy_env,
            })
        }
    }

    /// Proxy environment applied to hook children.
    pub fn proxy_env(&self) -> &crate::proxy::ProxyEnv {
        &self.proxy_env
    }

    /// Snapshot of the configured hooks in file order.
    pub fn specs(&self) -> Vec<HookSpec> {
        self.specs.read_or_recover().clone()
    }

    /// Snapshot of one configured hook by id.
    pub fn spec(&self, hook_id: &str) -> Option<HookSpec> {
        self.specs
            .read_or_recover()
            .iter()
            .find(|spec| spec.id == hook_id)
            .cloned()
    }

    /// Atomically replace the active hook configuration on this shared registry.
    ///
    /// Validation runs before the swap, so an invalid spec list leaves the active specs untouched.
    /// The transition tracker, in-process subscription channel and proxy environment stay attached
    /// to the same registry, so a hot reload neither loses observed state nor disconnects built-in
    /// subscribers.
    pub fn replace_specs(&self, specs: Vec<HookSpec>) -> Result<(), CoreError> {
        validate_spec_list(&specs)?;
        *self.specs.write_or_recover() = specs;
        Ok(())
    }

    /// Read, validate and activate one hooks document from `path`.
    ///
    /// The file is parsed with [`parse_hooks`], so the same charset, event, condition, timeout and
    /// duplicate-id rules as startup apply. Any read, parse or validation failure leaves the active
    /// specs unchanged. The tracker, subscription channel and proxy environment stay attached.
    pub fn reload_file(&self, path: &Path) -> Result<Vec<HookSpec>, CoreError> {
        let _guard = self.reload_lock.lock_or_recover();
        let specs = load_hooks(path)?;
        validate_spec_list(&specs)?;
        self.install_specs(specs)
    }

    /// Validate one candidate document, write it atomically to `path` and activate its specs.
    ///
    /// Validation runs before any file mutation, so an invalid candidate leaves both the previous
    /// file and the active specs untouched. A failed atomic write likewise keeps the previous file
    /// and active specs. The temporary file is a sibling of `path`, so the rename is atomic, and it
    /// is removed on failure.
    pub fn write_and_replace(
        &self,
        path: &Path,
        contents: &str,
    ) -> Result<Vec<HookSpec>, CoreError> {
        let _guard = self.reload_lock.lock_or_recover();
        let specs = parse_hooks(contents, path)?;
        validate_spec_list(&specs)?;
        write_hooks_atomic(path, contents)?;
        self.install_specs(specs)
    }

    fn install_specs(&self, specs: Vec<HookSpec>) -> Result<Vec<HookSpec>, CoreError> {
        *self.specs.write_or_recover() = specs.clone();
        Ok(specs)
    }

    /// Subscribe to derived hook events for in-process built-in consumers.
    ///
    /// The channel is bounded: a slow receiver lags without blocking or failing the actor, a
    /// dropped receiver is ignored, and a send with no subscribers discards the event.
    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<HookEvent> {
        self.events.subscribe()
    }

    /// Broadcast derived events to in-process subscribers after their event is durable.
    ///
    /// Sending never waits for a subscriber; a receiver that fell behind observes `Lagged` on its
    /// own side while the actor and command transaction continue unaffected.
    pub(crate) fn publish_events(&self, events: &[HookEvent]) {
        for event in events {
            let _ = self.events.send(event.clone());
        }
    }

    /// Directory the host owns, used as the `host` cwd and as the fallback.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Derive every hook event carried by one server event.
    ///
    /// This convenience path commits the tracker update immediately and exists for unit tests that
    /// exercise derivation without a database transaction. Production paths use
    /// [`Self::begin_tracker_view`] with [`Self::enqueue_in_tx`] (or the serialized derive in
    /// [`Self::enqueue_detached`]) and commit the view only after the database transaction
    /// committed.
    #[cfg(test)]
    pub(crate) fn derive_events(
        &self,
        event_id: &str,
        event: &ServerEvent,
        now: i64,
    ) -> Vec<HookEvent> {
        let mut tracker = self.tracker();
        self.derive_events_on(&mut tracker, event_id, event, now)
    }

    /// Snapshot the transition tracker for a transaction that has not committed yet.
    ///
    /// The returned view owns the registry's derivation gate until it is committed or dropped, so a
    /// concurrent detached derivation waits instead of writing an older snapshot over this
    /// transaction's committed state. Dropping the view without committing (a rolled-back
    /// transaction) releases the gate and leaves the shared tracker untouched.
    pub(crate) async fn begin_tracker_view(&self) -> HookTrackerView {
        let guard = self.tracker_gate.clone().lock_owned().await;
        HookTrackerView {
            tracker: self.tracker().clone(),
            _guard: guard,
        }
    }

    /// Publish a tracker view after its owning transaction committed.
    pub(crate) fn commit_tracker_view(&self, view: HookTrackerView) {
        let HookTrackerView { tracker, _guard } = view;
        *self.tracker() = tracker;
    }

    /// Derive every hook event carried by one server event against a transaction-local tracker.
    fn derive_events_on(
        &self,
        tracker: &mut HookTracker,
        event_id: &str,
        event: &ServerEvent,
        now: i64,
    ) -> Vec<HookEvent> {
        let mut derived = Vec::new();
        match event {
            ServerEvent::ThreadCreated { thread } => {
                let previous = tracker
                    .statuses
                    .insert(thread.thread_id.clone(), thread.status);
                tracker
                    .archived
                    .note(&thread.thread_id, thread.archived_at.is_some());
                derived.push(self.event(
                    HookEventKind::ThreadStarted,
                    event_id,
                    Some(&thread.thread_id),
                    None,
                    json!({ "thread": thread }),
                    now,
                ));
                derived.push(self.event(
                    HookEventKind::ThreadStatusChanged,
                    event_id,
                    Some(&thread.thread_id),
                    None,
                    json!({
                        "from": previous.map(|status| status.as_str()),
                        "to": thread.status.as_str(),
                        "thread": thread,
                    }),
                    now,
                ));
            }
            ServerEvent::ThreadUpdated { thread } => {
                let previous = tracker
                    .statuses
                    .insert(thread.thread_id.clone(), thread.status);
                if previous != Some(thread.status) {
                    derived.push(self.event(
                        HookEventKind::ThreadStatusChanged,
                        event_id,
                        Some(&thread.thread_id),
                        None,
                        json!({
                            "from": previous.map(|status| status.as_str()),
                            "to": thread.status.as_str(),
                            "thread": thread,
                        }),
                        now,
                    ));
                    if thread.status == ThreadStatus::Idle && previous.is_some() {
                        derived.push(self.event(
                            HookEventKind::ThreadIdle,
                            event_id,
                            Some(&thread.thread_id),
                            None,
                            json!({ "thread": thread }),
                            now,
                        ));
                    }
                }
                let archived = thread.archived_at.is_some();
                if tracker.archived.note(&thread.thread_id, archived) {
                    derived.push(self.event(
                        HookEventKind::ThreadArchived,
                        event_id,
                        Some(&thread.thread_id),
                        None,
                        json!({ "thread": thread }),
                        now,
                    ));
                }
            }
            ServerEvent::ThreadDeleted { thread_id } => {
                tracker.statuses.remove(thread_id);
                tracker.archived.remove(thread_id);
                derived.push(self.event(
                    HookEventKind::ThreadDeleted,
                    event_id,
                    Some(thread_id),
                    None,
                    json!({ "thread_id": thread_id }),
                    now,
                ));
            }
            ServerEvent::TurnQueued { turn } => {
                if tracker.submitted_turns.insert(&turn.turn_id) {
                    derived.push(self.event(
                        HookEventKind::PromptSubmitted,
                        event_id,
                        Some(&turn.thread_id),
                        Some(&turn.turn_id),
                        serde_json::to_value(turn).unwrap_or(Value::Null),
                        now,
                    ));
                }
            }
            ServerEvent::TurnStarted { turn } => {
                // A resumed interrupted turn reuses its turn_id; let its real terminal state emit
                // a fresh turn.ended instead of being suppressed by the startup interruption.
                tracker.terminal_turns.remove(&turn.turn_id);
                if tracker.submitted_turns.insert(&turn.turn_id) {
                    derived.push(self.event(
                        HookEventKind::PromptSubmitted,
                        event_id,
                        Some(&turn.thread_id),
                        Some(&turn.turn_id),
                        serde_json::to_value(turn).unwrap_or(Value::Null),
                        now,
                    ));
                }
                derived.push(self.event(
                    HookEventKind::TurnStarted,
                    event_id,
                    Some(&turn.thread_id),
                    Some(&turn.turn_id),
                    serde_json::to_value(turn).unwrap_or(Value::Null),
                    now,
                ));
            }
            ServerEvent::TurnCompleted { turn } => {
                if turn.origin != Some(TurnOrigin::DelegationRecord)
                    && tracker.terminal_turns.insert(&turn.turn_id)
                {
                    derived.push(self.event(
                        HookEventKind::TurnEnded,
                        event_id,
                        Some(&turn.thread_id),
                        Some(&turn.turn_id),
                        json!({
                            "outcome": turn.status.as_str(),
                            "turn": turn,
                        }),
                        now,
                    ));
                }
            }
            ServerEvent::TurnUpdated { turn } => {
                if turn.origin != Some(TurnOrigin::DelegationRecord)
                    && is_terminal_turn(turn.status)
                    && tracker.terminal_turns.insert(&turn.turn_id)
                {
                    derived.push(self.event(
                        HookEventKind::TurnEnded,
                        event_id,
                        Some(&turn.thread_id),
                        Some(&turn.turn_id),
                        json!({
                            "outcome": turn.status.as_str(),
                            "turn": turn,
                        }),
                        now,
                    ));
                }
            }
            ServerEvent::TurnInterrupted { thread_id, turn_id } => {
                if tracker.terminal_turns.insert(turn_id) {
                    derived.push(self.event(
                        HookEventKind::TurnEnded,
                        event_id,
                        Some(thread_id),
                        Some(turn_id),
                        json!({ "outcome": "interrupted", "thread_id": thread_id, "turn_id": turn_id }),
                        now,
                    ));
                }
            }
            ServerEvent::ApprovalRequested { approval } => {
                derived.push(self.event(
                    approval_event(approval.kind, false),
                    event_id,
                    Some(&approval.thread_id),
                    Some(&approval.turn_id),
                    serde_json::to_value(approval).unwrap_or(Value::Null),
                    now,
                ));
            }
            ServerEvent::ApprovalResolved { approval } => {
                derived.push(self.event(
                    approval_event(approval.kind, true),
                    event_id,
                    Some(&approval.thread_id),
                    Some(&approval.turn_id),
                    json!({
                        "status": approval.status.as_str(),
                        "approval": approval,
                    }),
                    now,
                ));
            }
            ServerEvent::ActionApprovalRequested {
                approval,
                workspace_id,
                pty_session_id,
            } => {
                derived.push(self.event(
                    HookEventKind::ActionApprovalWaiting,
                    event_id,
                    approval.thread_id.as_deref(),
                    None,
                    json!({
                        "approval": approval,
                        "workspace_id": workspace_id,
                        "pty_session_id": pty_session_id,
                    }),
                    now,
                ));
            }
            ServerEvent::ActionApprovalResolved {
                approval,
                workspace_id,
                pty_session_id,
            } => {
                derived.push(self.event(
                    HookEventKind::ActionApprovalResolved,
                    event_id,
                    approval.thread_id.as_deref(),
                    None,
                    json!({
                        "status": approval.status.as_str(),
                        "approval": approval,
                        "workspace_id": workspace_id,
                        "pty_session_id": pty_session_id,
                    }),
                    now,
                ));
            }
            ServerEvent::AuthRequired {
                thread_id,
                provider,
                message,
            } => {
                derived.push(self.event(
                    HookEventKind::AuthRequired,
                    event_id,
                    Some(thread_id),
                    None,
                    json!({ "provider": provider, "message": message }),
                    now,
                ));
            }
            ServerEvent::ThreadRenamed { thread } => {
                derived.push(self.event(
                    HookEventKind::ThreadRenamed,
                    event_id,
                    Some(&thread.thread_id),
                    None,
                    json!({ "thread": thread }),
                    now,
                ));
            }
            ServerEvent::ProjectDeleted { project_id } => {
                derived.push(self.event(
                    HookEventKind::ProjectDeleted,
                    event_id,
                    None,
                    None,
                    json!({ "project_id": project_id }),
                    now,
                ));
            }
            ServerEvent::WorkspaceUpdated { workspace } => {
                // Every committed workspace update is an observer event: status-preserving updates
                // (merge conflict set/cleared, branch rename, setup gate) must not be dropped.
                let previous = tracker
                    .workspaces
                    .insert(workspace.workspace_id.clone(), workspace.status);
                derived.push(self.event(
                    HookEventKind::WorkspaceUpdated,
                    event_id,
                    None,
                    None,
                    json!({
                        "from": previous.map(|status| status.as_str()),
                        "to": workspace.status.as_str(),
                        "workspace": workspace,
                    }),
                    now,
                ));
            }
            ServerEvent::CheckpointCreated { checkpoint } => {
                derived.push(self.event(
                    HookEventKind::CheckpointCreated,
                    event_id,
                    Some(&checkpoint.thread_id),
                    Some(&checkpoint.turn_id),
                    json!({ "checkpoint": checkpoint }),
                    now,
                ));
            }
            ServerEvent::CheckpointRestored {
                thread_id,
                restore_mode,
                rolled_back_turn_ids,
                restored_turn_ids,
            } => {
                derived.push(self.event(
                    HookEventKind::CheckpointRestored,
                    event_id,
                    Some(thread_id),
                    None,
                    json!({
                        "restore_mode": restore_mode.as_str(),
                        "rolled_back_turn_ids": rolled_back_turn_ids,
                        "restored_turn_ids": restored_turn_ids,
                    }),
                    now,
                ));
            }
            ServerEvent::PullRequestsUpdated {
                thread_id,
                pull_requests,
            } => {
                derived.push(self.event(
                    HookEventKind::PullRequestsUpdated,
                    event_id,
                    Some(thread_id),
                    None,
                    json!({ "pull_requests": pull_requests }),
                    now,
                ));
            }
            ServerEvent::QueueChanged {
                thread_id,
                queue_held,
                queued_turn_ids,
            } => {
                derived.push(self.event(
                    HookEventKind::QueueChanged,
                    event_id,
                    Some(thread_id),
                    None,
                    json!({
                        "queue_held": queue_held,
                        "queued_turn_ids": queued_turn_ids,
                    }),
                    now,
                ));
            }
            ServerEvent::SubagentStarted { run } => {
                derived.push(self.event(
                    HookEventKind::SubagentStarted,
                    event_id,
                    Some(&run.thread_id),
                    run.parent_turn_id.as_deref(),
                    json!({ "run": run }),
                    now,
                ));
            }
            ServerEvent::SubagentCompleted { thread_id, run } => {
                derived.push(self.event(
                    HookEventKind::SubagentCompleted,
                    event_id,
                    Some(thread_id),
                    run.parent_turn_id.as_deref(),
                    json!({
                        "status": run.status.as_str(),
                        "run": run,
                    }),
                    now,
                ));
            }
            ServerEvent::ProvidersUpdated { providers } => {
                derived.push(self.event(
                    HookEventKind::ProvidersUpdated,
                    event_id,
                    None,
                    None,
                    json!({ "providers": providers }),
                    now,
                ));
            }
            ServerEvent::RemoteHostsUpdated { hosts } => {
                derived.push(self.event(
                    HookEventKind::RemoteHostsUpdated,
                    event_id,
                    None,
                    None,
                    json!({ "hosts": hosts }),
                    now,
                ));
            }
            ServerEvent::BrowserSessionOpenedByAgent {
                session,
                project_id,
            } => {
                derived.push(self.event(
                    HookEventKind::BrowserSessionOpenedByAgent,
                    event_id,
                    session.thread_id.as_deref(),
                    None,
                    json!({
                        "session": session,
                        "project_id": project_id,
                    }),
                    now,
                ));
            }
            ServerEvent::BackgroundTaskUpdated { task } => match task.status {
                BackgroundTaskStatus::Running => {
                    if tracker.background_started.insert(&task.task_id) {
                        derived.push(self.event(
                            HookEventKind::BackgroundTaskStarted,
                            event_id,
                            Some(&task.thread_id),
                            Some(&task.turn_id),
                            json!({ "task": task }),
                            now,
                        ));
                    }
                }
                BackgroundTaskStatus::Completed
                | BackgroundTaskStatus::Failed
                | BackgroundTaskStatus::Cancelled => {
                    // Mark the task observed as started so a late running frame can never emit a
                    // second start after the first terminal report.
                    tracker.background_started.insert(&task.task_id);
                    if tracker.background_finished.insert(&task.task_id) {
                        derived.push(self.event(
                            HookEventKind::BackgroundTaskFinished,
                            event_id,
                            Some(&task.thread_id),
                            Some(&task.turn_id),
                            json!({
                                "status": task.status.as_str(),
                                "exit_code": task.exit_code,
                                "task": task,
                            }),
                            now,
                        ));
                    }
                }
                BackgroundTaskStatus::Unknown => {}
            },
            ServerEvent::BrowserApprovalRequested { approval } => {
                derived.push(self.event(
                    HookEventKind::BrowserApprovalWaiting,
                    event_id,
                    approval.thread_id.as_deref(),
                    approval.turn_id.as_deref(),
                    serde_json::to_value(approval).unwrap_or(Value::Null),
                    now,
                ));
            }
            ServerEvent::BrowserApprovalResolved { approval } => {
                derived.push(self.event(
                    HookEventKind::BrowserApprovalResolved,
                    event_id,
                    approval.thread_id.as_deref(),
                    approval.turn_id.as_deref(),
                    json!({
                        "status": approval.status.as_str(),
                        "approval": approval,
                    }),
                    now,
                ));
            }
            ServerEvent::AgentTeamGuardrailBlocked {
                worker_id,
                reason,
                detail,
            } => {
                derived.push(self.event(
                    HookEventKind::AgentTeamGuardrailBlocked,
                    event_id,
                    None,
                    None,
                    json!({
                        "worker_id": worker_id,
                        "reason": reason,
                        "detail": detail,
                    }),
                    now,
                ));
            }
            _ => {}
        }
        derived
    }

    /// Derive events for one committed server event and enqueue one `run_hook` effect per matching
    /// enabled spec.
    ///
    /// Derivation always runs, even when no external hook is configured, so the transition tracker
    /// and built-in subscribers keep the same event semantics. The returned events are not
    /// published here: the caller broadcasts them only after its transaction committed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn enqueue_in_tx(
        &self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        outbox: &OutboxWorker,
        tracker: &mut HookTrackerView,
        thread_id: &str,
        seq: i64,
        event: &ServerEvent,
        now: i64,
    ) -> Result<Vec<HookEvent>, CoreError> {
        let event_id = format!("{thread_id}:{seq}");
        let derived = self.derive_events_on(&mut tracker.tracker, &event_id, event, now);
        let specs = self.specs();
        for hook_event in &derived {
            for spec in specs.iter().filter(|spec| spec.matches(hook_event)) {
                let dedupe = format!(
                    "{}:{}:{}",
                    spec.id,
                    hook_event.event.as_str(),
                    hook_event.event_id
                );
                outbox
                    .enqueue_in_tx(
                        transaction,
                        "run_hook",
                        Some(&dedupe),
                        json!({ "hook_id": spec.id, "event": hook_event }),
                        HOOK_RETRIES,
                    )
                    .await?;
            }
        }
        Ok(derived)
    }

    /// Derive and enqueue hooks for a committed workspace-scoped event that has no thread stream.
    ///
    /// Notices are published after their command committed, so this delivery cannot share that
    /// transaction. Events with a stable identity reuse that deterministic event id, so retries
    /// dedupe against the same key; events that may legitimately repeat with identical fields keep
    /// a fresh `detached:<uuid>` id instead of collapsing a new occurrence.
    pub(crate) async fn enqueue_detached(
        &self,
        outbox: &OutboxWorker,
        event: &ServerEvent,
        now: i64,
    ) -> Result<(), CoreError> {
        let event_id = detached_event_id(event)
            .unwrap_or_else(|| format!("detached:{}", uuid::Uuid::now_v7()));
        // Serialize with a command's derive-to-commit transaction: the tracker view is advanced in
        // memory and committed before this task yields, so a slow actor transaction cannot replace
        // it afterwards with an older snapshot and a retried observer event cannot derive a
        // duplicate transition.
        let mut view = self.begin_tracker_view().await;
        let derived = self.derive_events_on(&mut view.tracker, &event_id, event, now);
        self.commit_tracker_view(view);
        let result = self.enqueue_detached_events(outbox, &derived).await;
        self.publish_events(&derived);
        result
    }

    /// Derive and enqueue a detached event of one kind that no [`ServerEvent`] derives.
    ///
    /// Session checkout commits and pushes happen outside the actor, so they use the same
    /// workspace-scoped delivery as [`Self::enqueue_detached`] with an explicitly built event and
    /// the caller's stable event id.
    pub(crate) async fn enqueue_detached_kind(
        &self,
        outbox: &OutboxWorker,
        event_id: &str,
        kind: HookEventKind,
        thread_id: Option<&str>,
        data: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let event = self.event(kind, event_id, thread_id, None, data, now);
        let result = self
            .enqueue_detached_events(outbox, std::slice::from_ref(&event))
            .await;
        self.publish_events(&[event]);
        result
    }

    /// Enqueue one deduplicated `run_hook` effect per enabled matching spec.
    async fn enqueue_detached_events(
        &self,
        outbox: &OutboxWorker,
        events: &[HookEvent],
    ) -> Result<(), CoreError> {
        let specs = self.specs();
        for hook_event in events {
            for spec in specs.iter().filter(|spec| spec.matches(hook_event)) {
                let dedupe = format!(
                    "{}:{}:{}",
                    spec.id,
                    hook_event.event.as_str(),
                    hook_event.event_id
                );
                outbox
                    .enqueue(
                        "run_hook",
                        Some(&dedupe),
                        json!({ "hook_id": spec.id, "event": hook_event }),
                        HOOK_RETRIES,
                    )
                    .await?;
                outbox.wake();
            }
        }
        Ok(())
    }

    /// Resolve the working directory of one hook run.
    pub async fn resolve_cwd(
        &self,
        spec: &HookSpec,
        event: &HookEvent,
        storage: &Storage,
    ) -> Result<PathBuf, String> {
        let candidate = match &spec.cwd {
            HookCwd::Host => self.data_dir.clone(),
            HookCwd::Thread => {
                let Some(thread_id) = event.thread_id.as_deref() else {
                    return Ok(self.data_dir.clone());
                };
                let Some(thread) = storage
                    .get_thread(thread_id)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(self.data_dir.clone());
                };
                let Some(workspace) = storage
                    .get_workspace(&thread.workspace_id)
                    .await
                    .map_err(|error| error.to_string())?
                else {
                    return Ok(self.data_dir.clone());
                };
                PathBuf::from(workspace.worktree_path)
            }
            HookCwd::Path(path) => path.clone(),
        };
        if candidate.is_dir() {
            Ok(candidate)
        } else {
            Err(format!(
                "hook `{}` cwd `{}` is not a directory",
                spec.id,
                candidate.display()
            ))
        }
    }

    fn event(
        &self,
        kind: HookEventKind,
        event_id: &str,
        thread_id: Option<&str>,
        turn_id: Option<&str>,
        data: Value,
        now: i64,
    ) -> HookEvent {
        HookEvent {
            hook_version: HOOK_VERSION.to_owned(),
            event: kind,
            event_id: event_id.to_owned(),
            occurred_at: now,
            host_id: self.host_id.clone(),
            thread_id: thread_id.map(str::to_owned),
            turn_id: turn_id.map(str::to_owned),
            data,
        }
    }

    fn tracker(&self) -> MutexGuard<'_, HookTracker> {
        self.tracker.lock_or_recover()
    }
}

/// Outbox handler that runs one configured command.
pub struct RunHookHandler {
    pub handle: tokio::runtime::Handle,
    pub storage: Storage,
    pub hooks: Arc<HookRegistry>,
}

impl EffectHandler for RunHookHandler {
    fn handle(&self, payload: &Value, heartbeat: &Heartbeat) -> Result<(), String> {
        let _ = heartbeat.renew();
        let hook_id = payload
            .get("hook_id")
            .and_then(Value::as_str)
            .ok_or_else(|| "run_hook payload has no hook_id".to_owned())?;
        let event_value = payload
            .get("event")
            .cloned()
            .ok_or_else(|| "run_hook payload has no event".to_owned())?;
        let event: HookEvent = serde_json::from_value(event_value)
            .map_err(|error| format!("run_hook payload is not a hook event: {error}"))?;
        let Some(spec) = self.hooks.spec(hook_id) else {
            // The hook was removed or renamed after the event committed; there is nothing to run.
            return Ok(());
        };
        if !spec.matches(&event) {
            return Ok(());
        }
        let cwd = self
            .handle
            .block_on(self.hooks.resolve_cwd(&spec, &event, &self.storage))?;
        let outcome = self.handle.block_on(run_hook_command(
            &spec,
            &event,
            &cwd,
            self.hooks.proxy_env(),
        ))?;
        let duration_ms = outcome.duration.as_millis();
        if outcome.success() {
            tracing::info!(
                hook_id,
                event = event.event.as_str(),
                duration_ms,
                stdout = %truncate(&outcome.stdout, 2048),
                "session hook finished"
            );
            Ok(())
        } else {
            tracing::warn!(
                hook_id,
                event = event.event.as_str(),
                duration_ms,
                stderr = %truncate(&outcome.stderr, 2048),
                "session hook failed"
            );
            Err(format!(
                "hook `{hook_id}` exited with status {:?}",
                outcome.status
            ))
        }
    }
}

/// Load `<data dir>/hooks.toml`; a missing file is an empty configuration.
pub fn load_hooks(path: &Path) -> Result<Vec<HookSpec>, CoreError> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(CoreError::Io(error)),
    };
    parse_hooks(&contents, path)
}

/// Parse and validate one hooks document.
pub fn parse_hooks(contents: &str, path: &Path) -> Result<Vec<HookSpec>, CoreError> {
    let raw: RawHooks = toml::from_str(contents).map_err(|error| {
        CoreError::InvalidInput(format!(
            "hooks file `{}` is not valid: {error}",
            path.display()
        ))
    })?;
    if raw.hooks.len() > MAX_HOOKS {
        return Err(invalid(
            path,
            format!("at most {MAX_HOOKS} hooks may be declared"),
        ));
    }
    let mut seen = HashSet::new();
    let mut specs = Vec::with_capacity(raw.hooks.len());
    for (index, hook) in raw.hooks.into_iter().enumerate() {
        let label = format!("hook #{}", index + 1);
        let id = hook.id.trim().to_owned();
        validate_hook_id(&id).map_err(|message| invalid(path, format!("{label} {message}")))?;
        if !seen.insert(id.clone()) {
            return Err(invalid(
                path,
                format!("hook id `{id}` is declared more than once"),
            ));
        }
        let event = HookEventPattern::parse(&hook.event)
            .map_err(|message| invalid(path, format!("{label} {message}")))?;
        if hook.command.trim().is_empty() {
            return Err(invalid(path, format!("{label} has an empty command")));
        }
        if hook.command.len() > MAX_TEXT_BYTES || hook.command.contains('\0') {
            return Err(invalid(
                path,
                format!("{label} command is too long or invalid"),
            ));
        }
        if hook.args.len() > MAX_ARGS {
            return Err(invalid(
                path,
                format!("{label} has more than {MAX_ARGS} args"),
            ));
        }
        for arg in &hook.args {
            if arg.len() > MAX_TEXT_BYTES || arg.contains('\0') {
                return Err(invalid(
                    path,
                    format!("{label} has an argument that is too long or invalid"),
                ));
            }
        }
        if hook.env.len() > MAX_ENV {
            return Err(invalid(
                path,
                format!("{label} has more than {MAX_ENV} environment entries"),
            ));
        }
        for (key, value) in &hook.env {
            if key.is_empty()
                || key.len() > MAX_TEXT_BYTES
                || key.contains('=')
                || key.contains('\0')
                || value.len() > MAX_TEXT_BYTES
                || value.contains('\0')
            {
                return Err(invalid(
                    path,
                    format!("{label} has an invalid environment entry"),
                ));
            }
        }
        let when = parse_condition(path, &label, hook.when)?;
        let timeout_secs = hook.timeout_secs.unwrap_or(DEFAULT_HOOK_TIMEOUT_SECS);
        if timeout_secs == 0 || timeout_secs > MAX_HOOK_TIMEOUT_SECS {
            return Err(invalid(
                path,
                format!("{label} timeout_secs must be between 1 and {MAX_HOOK_TIMEOUT_SECS}"),
            ));
        }
        let cwd = match hook.cwd.as_deref() {
            None | Some("thread") => HookCwd::Thread,
            Some("host") => HookCwd::Host,
            Some(value) => {
                let path_buf = PathBuf::from(value);
                if !path_buf.is_absolute() {
                    return Err(invalid(
                        path,
                        format!(
                            "{label} cwd `{value}` must be `host`, `thread` or an absolute path"
                        ),
                    ));
                }
                HookCwd::Path(path_buf)
            }
        };
        specs.push(HookSpec {
            id,
            event,
            when,
            command: hook.command,
            args: hook.args,
            cwd,
            timeout: Duration::from_secs(timeout_secs),
            env: hook.env,
            enabled: hook.enabled.unwrap_or(true),
        });
    }
    Ok(specs)
}

/// Run one hook command with the event as JSON on standard input.
pub async fn run_hook_command(
    spec: &HookSpec,
    event: &HookEvent,
    cwd: &Path,
    proxy_env: &crate::proxy::ProxyEnv,
) -> Result<HookOutcome, String> {
    let payload = serde_json::to_vec(event)
        .map_err(|error| format!("event could not be encoded: {error}"))?;
    let mut command = Command::new(&spec.command);
    command
        .args(&spec.args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .envs(&spec.env)
        .env_remove("BRAID_AUTH_TOKEN")
        .env("BRAID_HOOK_ID", &spec.id)
        .env("BRAID_HOOK_VERSION", HOOK_VERSION)
        .env("BRAID_EVENT", event.event.as_str())
        .env("BRAID_EVENT_ID", &event.event_id);
    proxy_env.apply_tokio(&mut command);
    if let Some(host_id) = &event.host_id {
        command.env("BRAID_HOST_ID", host_id);
    }
    if let Some(thread_id) = &event.thread_id {
        command.env("BRAID_THREAD_ID", thread_id);
    }
    if let Some(turn_id) = &event.turn_id {
        command.env("BRAID_TURN_ID", turn_id);
    }
    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|error| format!("hook `{}` could not start: {error}", spec.id))?;
    if let Some(mut stdin) = child.stdin.take() {
        if let Err(error) = stdin.write_all(&payload).await {
            // A command that exits before reading its input is still a successful observer.
            if error.kind() != std::io::ErrorKind::BrokenPipe {
                return Err(format!("hook `{}` stdin write failed: {error}", spec.id));
            }
        }
        let _ = stdin.shutdown().await;
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let read_stdout = tokio::spawn(read_bounded(stdout));
    let read_stderr = tokio::spawn(read_bounded(stderr));
    let status = match tokio::time::timeout(spec.timeout, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => {
            let _ = child.kill().await;
            return Err(format!("hook `{}` could not finish: {error}", spec.id));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(format!(
                "hook `{}` timed out after {}s",
                spec.id,
                spec.timeout.as_secs()
            ));
        }
    };
    let stdout = join_bounded(read_stdout).await;
    let stderr = join_bounded(read_stderr).await;
    Ok(HookOutcome {
        status: status.code(),
        stdout,
        stderr,
        duration: started.elapsed(),
    })
}

fn sample_thread(status: &str) -> Value {
    json!({
        "thread_id": "test-thread",
        "project_id": "test-project",
        "workspace_id": "test-workspace",
        "title": "Test thread",
        "status": status,
        "provider": "codex",
        "provider_session_id": "test-provider-session",
        "model": "gpt-5",
        "reasoning_effort": null,
        "permission_mode": "supervised",
        "interaction_mode": "normal",
        "queue_held": false,
        "last_event_seq": 1,
        "updated_at": 1_700_000_000_000_i64,
        "archived_at": null,
        "pinned_at": null,
        "completed_at": null,
        "forked_from_thread_id": null,
        "context_usage": null,
        "queued_count": 0,
        "team_mode": "unknown",
        "promoted_to_orchestrator_after_turn_id": null,
        "promoted_discussion_rounds": null,
    })
}

fn sample_turn(status: &str) -> Value {
    let queued = status == "queued";
    let finished = !matches!(
        status,
        "queued" | "preparing" | "running" | "waiting_approval"
    );
    json!({
        "turn_id": "test-turn",
        "thread_id": "test-thread",
        "ordinal": 1,
        "status": status,
        "queue_position": null,
        "steer_when_ready_turn_id": null,
        "provider": "codex",
        "model": "gpt-5",
        "reasoning_effort": null,
        "user_message": { "text": "Please check the build", "attachments": [] },
        "origin": "user",
        "wake_of_turn_id": null,
        "wake_source": null,
        "usage": null,
        "error_code": null,
        "error_message": null,
        "wait": null,
        "created_at": 1_700_000_000_000_i64,
        "started_at": if queued { Value::Null } else { json!(1_700_000_000_001_i64) },
        "finished_at": if finished { json!(1_700_000_000_002_i64) } else { Value::Null },
        "first_token_at": null,
        "assistant_message": null,
        "reasoning_summary": null,
        "assistant_blob_sha256": null,
        "checkpoint_id": null,
        "tool_calls": [],
        "items": null,
        "rolled_back_at": null,
        "rolled_back_by_checkpoint_id": null,
    })
}

fn sample_approval(kind: &str, status: &str) -> Value {
    let resolved = status != "pending";
    let answered = status == "answered";
    json!({
        "approval_id": "test-approval",
        "thread_id": "test-thread",
        "turn_id": "test-turn",
        "subagent_id": null,
        "agent_team_worker_id": null,
        "kind": kind,
        "status": status,
        "request": {
            "tool_name": "shell",
            "command": "pnpm test",
            "payload": {},
        },
        "decision": if resolved {
            json!({
                "outcome": status,
                "modified_input": null,
                "answer": if answered { json!("Test answer") } else { Value::Null },
                "answers": if answered { json!(["Test answer"]) } else { Value::Null },
                "answers_grouped": null,
            })
        } else {
            Value::Null
        },
        "resolved_by_client": if resolved { json!("test-client") } else { Value::Null },
        "created_at": 1_700_000_000_000_i64,
        "resolved_at": if resolved { json!(1_700_000_000_010_i64) } else { Value::Null },
    })
}

fn sample_action_approval(status: &str) -> Value {
    json!({
        "approval_id": "test-action-approval",
        "workspace_id": "test-workspace",
        "thread_id": "test-thread",
        "action_id": "test-action",
        "command_sha256": "0123456789abcdef",
        "canonical_commands": ["pnpm test"],
        "status": status,
    })
}

fn sample_browser_approval(status: &str) -> Value {
    let resolved = status != "pending";
    json!({
        "approval_id": "test-approval",
        "session_id": "test-browser-session",
        "thread_id": "test-thread",
        "turn_id": "test-turn",
        "action_kind": "upload_file",
        "target_origin": "https://example.test",
        "payload_summary": {},
        "status": status,
        "decided_by": if resolved { json!("test-client") } else { Value::Null },
        "created_at": 1_700_000_000_000_i64,
        "decided_at": if resolved { json!(1_700_000_000_010_i64) } else { Value::Null },
    })
}

fn sample_background_task(status: &str) -> Value {
    let running = status == "running";
    json!({
        "task_id": "test-task",
        "thread_id": "test-thread",
        "turn_id": "test-turn",
        "turn_ordinal": 1,
        "kind": "provider_job",
        "source": "provider_tool",
        "status": status,
        "title": "Background task",
        "badge": "Background",
        "command": "pnpm dev",
        "cwd": "/tmp/test-workspace",
        "output_preview": "ready",
        "output_blob_sha256": "0123456789abcdef",
        "output_truncated": false,
        "exit_code": if status == "completed" { json!(0) } else { Value::Null },
        "returned_to_session": false,
        "can_cancel": running,
        "class": "task",
        "wake_policy": "notify_only",
        "service_url": null,
        "service_ready": false,
        "started_at": 1_700_000_000_000_i64,
        "finished_at": if running { Value::Null } else { json!(1_700_000_000_002_i64) },
        "updated_at": 1_700_000_000_002_i64,
    })
}

fn sample_subagent(status: &str) -> Value {
    let finished = status != "running";
    json!({
        "subagent_id": "test-subagent",
        "thread_id": "test-thread",
        "parent_turn_id": "test-turn",
        "parent_tool_call_id": null,
        "provider": "codex",
        "model": "gpt-5",
        "title": "Inspect the scheduler",
        "prompt": "Inspect the scheduler and report",
        "status": status,
        "progress": null,
        "result_preview": null,
        "error_code": null,
        "started_at": 1_700_000_000_000_i64,
        "finished_at": if finished { json!(1_700_000_000_002_i64) } else { Value::Null },
        "capabilities": {
            "native_child_events": true,
            "steer": true,
            "cancel": true,
            "child_approval": true,
            "session_fork": false,
        },
        "item_count": 0,
        "last_sequence": 0,
        "changed_files": [{
            "path": "src/lib.rs",
            "additions": 2,
            "deletions": 1,
            "diff": "@@ -1 +1 @@\n-old\n+new",
        }],
        "browser_session_id": null,
        "browser_run_id": null,
        "isolated_browser_only": false,
    })
}

fn sample_workspace(status: &str) -> Value {
    json!({
        "workspace_id": "test-workspace",
        "project_id": "test-project",
        "kind": "worktree",
        "status": status,
        "branch_name": "braid/test-thread",
        "worktree_path": "/tmp/test-workspace",
        "created_at": 1_700_000_000_000_i64,
        "updated_at": 1_700_000_000_002_i64,
        "base_branch": "main",
        "merge_conflict": null,
        "setup_gate": "none",
    })
}

fn sample_browser_session() -> Value {
    json!({
        "session_id": "test-browser-session",
        "space_id": "test-browser-space",
        "thread_id": "test-thread",
        "target_id": "test-target",
        "url": "https://example.test",
        "title": "Example",
        "favicon_url": "https://example.test/favicon.ico",
        "muted": false,
        "loading": false,
        "discarded": false,
        "status": "active",
        "last_snapshot_id": "test-snapshot",
        "last_error": {
            "kind": "timed_out",
            "url": "https://example.test",
            "error_code": "navigation_timeout",
            "message": "Navigation timed out",
            "can_proceed_unsafe": false,
            "auto_retry_eligible": true,
            "occurred_at": 1_700_000_000_000_i64,
        },
        "created_at": 1_700_000_000_000_i64,
        "updated_at": 1_700_000_000_002_i64,
    })
}

/// Build the synthetic event used by `braid hooks test`.
///
/// The envelope `thread_id`/`turn_id` and the payload mirror what the host derives for that event
/// kind (including `None` ids for host-wide events), so `when` conditions and `BRAID_THREAD_ID` /
/// `BRAID_TURN_ID` behave in a test the same way they do on real events. `changes.committed` and
/// `changes.pushed` use the synthetic `test-thread` context so `cwd = "thread"` and `thread_id`
/// filters can be exercised; a real detached checkout event names the workspace's first bound
/// thread when one exists and omits `thread_id` otherwise.
pub fn sample_event(kind: HookEventKind, host_id: Option<String>) -> HookEvent {
    const THREAD: &str = "test-thread";
    const TURN: &str = "test-turn";
    let (thread_id, turn_id, data) = match kind {
        HookEventKind::ThreadStarted => (
            Some(THREAD),
            None,
            json!({ "thread": sample_thread("idle") }),
        ),
        HookEventKind::ThreadIdle => (
            Some(THREAD),
            None,
            json!({ "thread": sample_thread("idle") }),
        ),
        HookEventKind::ThreadArchived => {
            let mut thread = sample_thread("idle");
            thread["archived_at"] = json!(1_700_000_000_100_i64);
            (Some(THREAD), None, json!({ "thread": thread }))
        }
        HookEventKind::ThreadDeleted => (Some(THREAD), None, json!({ "thread_id": "test-thread" })),
        HookEventKind::ThreadStatusChanged => (
            Some(THREAD),
            None,
            json!({
                "from": "working",
                "to": "idle",
                "thread": sample_thread("idle"),
            }),
        ),
        HookEventKind::PromptSubmitted => (Some(THREAD), Some(TURN), sample_turn("queued")),
        HookEventKind::TurnStarted => (Some(THREAD), Some(TURN), sample_turn("running")),
        HookEventKind::TurnEnded => (
            Some(THREAD),
            Some(TURN),
            json!({
                "outcome": "completed",
                "turn": sample_turn("completed"),
            }),
        ),
        HookEventKind::ApprovalWaiting => (
            Some(THREAD),
            Some(TURN),
            sample_approval("tool_approval", "pending"),
        ),
        HookEventKind::ApprovalResolved => (
            Some(THREAD),
            Some(TURN),
            json!({
                "status": "approved",
                "approval": sample_approval("tool_approval", "approved"),
            }),
        ),
        HookEventKind::QuestionWaiting => (
            Some(THREAD),
            Some(TURN),
            sample_approval("user_input_question", "pending"),
        ),
        HookEventKind::QuestionResolved => (
            Some(THREAD),
            Some(TURN),
            json!({
                "status": "answered",
                "approval": sample_approval("user_input_question", "answered"),
            }),
        ),
        HookEventKind::ActionApprovalWaiting => (
            Some(THREAD),
            None,
            json!({
                "approval": sample_action_approval("pending"),
                "workspace_id": "test-workspace",
                "pty_session_id": "test-pty-session",
            }),
        ),
        HookEventKind::ActionApprovalResolved => (
            Some(THREAD),
            None,
            json!({
                "status": "allowed_once",
                "approval": sample_action_approval("allowed_once"),
                "workspace_id": "test-workspace",
                "pty_session_id": "test-pty-session",
            }),
        ),
        HookEventKind::AuthRequired => (
            Some(THREAD),
            None,
            json!({
                "provider": "codex",
                "message": "Sign in to Codex",
            }),
        ),
        HookEventKind::ChangesCommitted => (
            Some(THREAD),
            None,
            json!({
                "workspace_id": "test-workspace",
                "branch": "braid/test-thread",
                "head": "abc123",
                "subject": "Test commit",
            }),
        ),
        HookEventKind::ChangesPushed => (
            Some(THREAD),
            None,
            json!({
                "workspace_id": "test-workspace",
                "branch": "braid/test-thread",
                "head": "abc123",
            }),
        ),
        HookEventKind::ThreadRenamed => {
            let mut thread = sample_thread("idle");
            thread["title"] = json!("Renamed thread");
            (Some(THREAD), None, json!({ "thread": thread }))
        }
        HookEventKind::ProjectDeleted => (None, None, json!({ "project_id": "test-project" })),
        HookEventKind::WorkspaceUpdated => (
            None,
            None,
            json!({
                "from": "active",
                "to": "cleaned",
                "workspace": sample_workspace("cleaned"),
            }),
        ),
        HookEventKind::CheckpointCreated => (
            Some(THREAD),
            Some(TURN),
            json!({
                "checkpoint": {
                    "checkpoint_id": "test-checkpoint",
                    "thread_id": "test-thread",
                    "turn_id": "test-turn",
                    "kind": "turn",
                    "created_at": 1_700_000_000_000_i64,
                    "skipped_files": [],
                },
            }),
        ),
        HookEventKind::CheckpointRestored => (
            Some(THREAD),
            None,
            json!({
                "restore_mode": "files_and_conversation",
                "rolled_back_turn_ids": ["test-turn"],
                "restored_turn_ids": ["previous-turn"],
            }),
        ),
        HookEventKind::PullRequestsUpdated => (Some(THREAD), None, json!({ "pull_requests": [] })),
        HookEventKind::QueueChanged => (
            Some(THREAD),
            None,
            json!({
                "queue_held": false,
                "queued_turn_ids": [],
            }),
        ),
        HookEventKind::SubagentStarted => (
            Some(THREAD),
            Some(TURN),
            json!({ "run": sample_subagent("running") }),
        ),
        HookEventKind::SubagentCompleted => (
            Some(THREAD),
            Some(TURN),
            json!({
                "status": "completed",
                "run": sample_subagent("completed"),
            }),
        ),
        HookEventKind::ProvidersUpdated => (None, None, json!({ "providers": [] })),
        HookEventKind::RemoteHostsUpdated => (None, None, json!({ "hosts": [] })),
        HookEventKind::BrowserSessionOpenedByAgent => (
            Some(THREAD),
            None,
            json!({
                "session": sample_browser_session(),
                "project_id": "test-project",
            }),
        ),
        HookEventKind::BackgroundTaskStarted => (
            Some(THREAD),
            Some(TURN),
            json!({ "task": sample_background_task("running") }),
        ),
        HookEventKind::BackgroundTaskFinished => (
            Some(THREAD),
            Some(TURN),
            json!({
                "status": "completed",
                "exit_code": 0,
                "task": sample_background_task("completed"),
            }),
        ),
        HookEventKind::BrowserApprovalWaiting => {
            (Some(THREAD), Some(TURN), sample_browser_approval("pending"))
        }
        HookEventKind::BrowserApprovalResolved => (
            Some(THREAD),
            Some(TURN),
            json!({
                "status": "approved",
                "approval": sample_browser_approval("approved"),
            }),
        ),
        HookEventKind::AgentTeamGuardrailBlocked => (
            None,
            None,
            json!({
                "worker_id": "test-run",
                "reason": "read_only",
                "detail": "blocked a write tool call",
            }),
        ),
    };
    HookEvent {
        hook_version: HOOK_VERSION.to_owned(),
        event: kind,
        event_id: "test:0".to_owned(),
        occurred_at: crate::now_ms(),
        host_id,
        thread_id: thread_id.map(str::to_owned),
        turn_id: turn_id.map(str::to_owned),
        data,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHooks {
    #[serde(default)]
    hooks: Vec<RawHook>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHook {
    id: String,
    event: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    enabled: Option<bool>,
    /// Optional match conditions; `filter` is accepted as an alias.
    #[serde(default, alias = "filter")]
    when: Option<RawHookCondition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHookCondition {
    outcome: Option<String>,
    status: Option<String>,
    provider: Option<String>,
    workspace_id: Option<String>,
    workspace_id_contains: Option<String>,
    thread_id: Option<String>,
    origin: Option<String>,
}

/// Validate a constructed spec list with the same bounds the document parser enforces.
fn validate_spec_list(specs: &[HookSpec]) -> Result<(), CoreError> {
    if specs.len() > MAX_HOOKS {
        return Err(CoreError::InvalidInput(format!(
            "at most {MAX_HOOKS} hooks may be declared"
        )));
    }
    let mut seen = HashSet::with_capacity(specs.len());
    for spec in specs {
        validate_hook_spec(spec)
            .map_err(|message| CoreError::InvalidInput(format!("hook `{}`: {message}", spec.id)))?;
        if !seen.insert(spec.id.as_str()) {
            return Err(CoreError::InvalidInput(format!(
                "hook id `{}` is declared more than once",
                spec.id
            )));
        }
    }
    Ok(())
}

/// Replace `path` with `contents` through a sibling temporary file and rename.
///
/// The temporary file is created with owner-only permissions, flushed before the rename and
/// removed when any step fails, so the destination is either the old file or the complete new one.
fn write_hooks_atomic(path: &Path, contents: &str) -> Result<(), CoreError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(HOOKS_FILE_NAME);
    let temporary = parent.join(format!(".{file_name}.tmp-{}", uuid::Uuid::now_v7()));
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(CoreError::Io)?;
    let outcome = file
        .write_all(contents.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(CoreError::Io)
        .and_then(|()| {
            drop(file);
            fs::rename(&temporary, path).map_err(CoreError::Io)
        });
    if outcome.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    outcome
}

/// Validate the fields a constructed spec must carry, matching the hooks document parser.
fn validate_hook_spec(spec: &HookSpec) -> Result<(), String> {
    validate_hook_id(&spec.id)?;
    if spec.command.trim().is_empty() {
        return Err("has an empty command".to_owned());
    }
    if spec.command.len() > MAX_TEXT_BYTES || spec.command.contains('\0') {
        return Err("command is too long or invalid".to_owned());
    }
    if spec.args.len() > MAX_ARGS {
        return Err(format!("has more than {MAX_ARGS} args"));
    }
    for arg in &spec.args {
        if arg.len() > MAX_TEXT_BYTES || arg.contains('\0') {
            return Err("has an argument that is too long or invalid".to_owned());
        }
    }
    if spec.env.len() > MAX_ENV {
        return Err(format!("has more than {MAX_ENV} environment entries"));
    }
    for (key, value) in &spec.env {
        if key.is_empty()
            || key.len() > MAX_TEXT_BYTES
            || key.contains('=')
            || key.contains('\0')
            || value.len() > MAX_TEXT_BYTES
            || value.contains('\0')
        {
            return Err("has an invalid environment entry".to_owned());
        }
    }
    if spec.timeout.is_zero() || spec.timeout > Duration::from_secs(MAX_HOOK_TIMEOUT_SECS) {
        return Err(format!(
            "timeout_secs must be between 1 and {MAX_HOOK_TIMEOUT_SECS}"
        ));
    }
    Ok(())
}

fn validate_hook_id(id: &str) -> Result<(), String> {
    if id.trim().is_empty() {
        return Err("has an empty id".to_owned());
    }
    if id.len() > MAX_HOOK_ID_LEN
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(format!(
            "id `{id}` must use only letters, digits, `-` and `_` and be at most {MAX_HOOK_ID_LEN} characters"
        ));
    }
    Ok(())
}

fn parse_condition(
    path: &Path,
    label: &str,
    raw: Option<RawHookCondition>,
) -> Result<HookCondition, CoreError> {
    let Some(raw) = raw else {
        return Ok(HookCondition::default());
    };
    Ok(HookCondition {
        outcome: clean_condition(path, label, "outcome", raw.outcome)?,
        status: clean_condition(path, label, "status", raw.status)?,
        provider: clean_condition(path, label, "provider", raw.provider)?,
        workspace_id: clean_condition(path, label, "workspace_id", raw.workspace_id)?,
        workspace_id_contains: clean_condition(
            path,
            label,
            "workspace_id_contains",
            raw.workspace_id_contains,
        )?,
        thread_id: clean_condition(path, label, "thread_id", raw.thread_id)?,
        origin: clean_condition(path, label, "origin", raw.origin)?,
    })
}

fn clean_condition(
    path: &Path,
    label: &str,
    key: &str,
    value: Option<String>,
) -> Result<Option<String>, CoreError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid(
            path,
            format!("{label} `when` `{key}` must not be empty"),
        ));
    }
    if trimmed.len() > MAX_TEXT_BYTES || trimmed.contains('\0') {
        return Err(invalid(
            path,
            format!("{label} `when` `{key}` is too long or invalid"),
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn invalid(path: &Path, message: String) -> CoreError {
    CoreError::InvalidInput(format!("hooks file `{}`: {message}", path.display()))
}

/// Stable event id for a detached event that carries enough identity to distinguish occurrences.
///
/// Returns `None` when the same event fields can legitimately repeat for a new occurrence, so the
/// caller keeps a fresh unique id instead of deduplicating a real repeat away.
/// Stable content digest used to distinguish detached events whose identifying fields changed
/// without advancing a timestamp.
fn stable_content_digest<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    hex::encode(Sha256::digest(&bytes))
}

/// Stable identifier of the observation/attention event carried by one wire event.
///
/// The identifier is qualified by the derived hook event kind and a stable observation identity,
/// so it stays unique across different observation events and identical across replay, reconnect
/// and duplicate stream deliveries. Only notifiable lifecycle events carry one; streaming deltas,
/// progress updates without a notification state and other unclassified events stay `None`.
/// Repeated `BackgroundTaskUpdated` progress frames share the identity of the transition they
/// belong to, so a client deduplicates them as one notification.
pub fn notification_hook_event_id(event: &ServerEvent, seq: i64) -> Option<String> {
    match event {
        ServerEvent::ApprovalRequested { approval } => Some(format!(
            "{}:{}:{}",
            approval_event(approval.kind, false).as_str(),
            approval.approval_id,
            approval.status.as_str()
        )),
        ServerEvent::ApprovalResolved { approval } => Some(format!(
            "{}:{}:{}",
            approval_event(approval.kind, true).as_str(),
            approval.approval_id,
            approval.status.as_str()
        )),
        ServerEvent::ActionApprovalRequested { approval, .. } => Some(format!(
            "action_approval.waiting:{}:{}",
            approval.approval_id,
            approval.status.as_str()
        )),
        ServerEvent::ActionApprovalResolved { approval, .. } => Some(format!(
            "action_approval.resolved:{}:{}",
            approval.approval_id,
            approval.status.as_str()
        )),
        ServerEvent::BrowserApprovalRequested { approval } => Some(format!(
            "browser_approval.waiting:{}:{}:{}",
            approval.session_id,
            approval.approval_id,
            approval.status.as_str()
        )),
        ServerEvent::BrowserApprovalResolved { approval } => Some(format!(
            "browser_approval.resolved:{}:{}:{}",
            approval.session_id,
            approval.approval_id,
            approval.status.as_str()
        )),
        ServerEvent::AuthRequired {
            thread_id,
            provider,
            ..
        } => Some(format!("auth.required:{thread_id}:{provider}:{seq}")),
        ServerEvent::TurnCompleted { turn }
            if turn.origin != Some(TurnOrigin::DelegationRecord) =>
        {
            Some(format!(
                "turn.ended:{}:{}:{}",
                turn.thread_id,
                turn.turn_id,
                turn.status.as_str()
            ))
        }
        ServerEvent::TurnUpdated { turn }
            if turn.origin != Some(TurnOrigin::DelegationRecord)
                && is_terminal_turn(turn.status) =>
        {
            Some(format!(
                "turn.ended:{}:{}:{}",
                turn.thread_id,
                turn.turn_id,
                turn.status.as_str()
            ))
        }
        ServerEvent::TurnInterrupted { thread_id, turn_id } => {
            Some(format!("turn.ended:{thread_id}:{turn_id}:interrupted"))
        }
        ServerEvent::BackgroundTaskUpdated { task } => match task.status {
            BackgroundTaskStatus::Running => {
                Some(format!("background_task.started:{}", task.task_id))
            }
            BackgroundTaskStatus::Completed
            | BackgroundTaskStatus::Failed
            | BackgroundTaskStatus::Cancelled => Some(format!(
                "background_task.finished:{}:{}",
                task.task_id,
                task.status.as_str()
            )),
            BackgroundTaskStatus::Unknown => None,
        },
        ServerEvent::AgentTeamGuardrailBlocked {
            worker_id, reason, ..
        } => Some(format!(
            "agent_team.guardrail_blocked:{worker_id}:{reason}:{seq}"
        )),
        _ => None,
    }
}

fn detached_event_id(event: &ServerEvent) -> Option<String> {
    match event {
        ServerEvent::WorkspaceUpdated { workspace } => Some(format!(
            "workspace:{}:updated:{}:{}:{}",
            workspace.workspace_id,
            workspace.updated_at,
            workspace.status.as_str(),
            stable_content_digest(workspace)
        )),
        ServerEvent::ThreadUpdated { thread } => Some(format!(
            "thread:{}:updated:{}:{}:{}:{}",
            thread.thread_id,
            thread.updated_at,
            thread.status.as_str(),
            if thread.archived_at.is_some() {
                "archived"
            } else {
                "active"
            },
            stable_content_digest(thread)
        )),
        ServerEvent::TurnUpdated { turn } => turn.finished_at.or(turn.rolled_back_at).map(|at| {
            format!(
                "turn:{}:updated:{}:{}:{}",
                turn.turn_id,
                turn.status.as_str(),
                at,
                stable_content_digest(turn)
            )
        }),
        ServerEvent::ActionApprovalRequested {
            approval,
            workspace_id,
            ..
        }
        | ServerEvent::ActionApprovalResolved {
            approval,
            workspace_id,
            ..
        } => Some(format!(
            "workspace:{workspace_id}:action_approval:{}:{}",
            approval.approval_id,
            approval.status.as_str()
        )),
        ServerEvent::BrowserApprovalRequested { approval }
        | ServerEvent::BrowserApprovalResolved { approval } => Some(format!(
            "browser:{}:approval:{}:{}",
            approval.session_id,
            approval.approval_id,
            approval.status.as_str()
        )),
        _ => None,
    }
}

fn approval_event(kind: ApprovalKind, resolved: bool) -> HookEventKind {
    match (kind, resolved) {
        (ApprovalKind::UserInputQuestion, false) => HookEventKind::QuestionWaiting,
        (ApprovalKind::UserInputQuestion, true) => HookEventKind::QuestionResolved,
        (_, false) => HookEventKind::ApprovalWaiting,
        (_, true) => HookEventKind::ApprovalResolved,
    }
}

fn is_terminal_turn(status: TurnStatus) -> bool {
    matches!(
        status,
        TurnStatus::Completed
            | TurnStatus::Interrupted
            | TurnStatus::Failed
            | TurnStatus::Cancelled
    )
}

fn truncate(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{kept}…")
    } else {
        kept
    }
}

async fn read_bounded<R>(reader: Option<R>) -> String
where
    R: AsyncRead + Unpin,
{
    let Some(mut reader) = reader else {
        return String::new();
    };
    let mut kept = Vec::with_capacity(4096);
    let mut buffer = [0_u8; 8192];
    loop {
        match reader.read(&mut buffer).await {
            Ok(0) => break,
            Ok(read) => {
                if kept.len() < MAX_CAPTURED_OUTPUT {
                    let take = read.min(MAX_CAPTURED_OUTPUT - kept.len());
                    kept.extend_from_slice(&buffer[..take]);
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

async fn join_bounded(mut handle: tokio::task::JoinHandle<String>) -> String {
    match tokio::time::timeout(Duration::from_secs(1), &mut handle).await {
        Ok(Ok(text)) => text,
        Ok(Err(_)) => String::new(),
        Err(_) => {
            handle.abort();
            String::new()
        }
    }
}

/// Read the recent `run_hook` deliveries of one host.
pub async fn list_hook_runs(
    storage: &Storage,
    limit: usize,
) -> Result<Vec<HookRunRecord>, CoreError> {
    list_hook_runs_with_status(storage, limit, None).await
}

/// Read the recent `run_hook` deliveries of one host, optionally filtered by outbox status.
pub async fn list_hook_runs_with_status(
    storage: &Storage,
    limit: usize,
    status: Option<&str>,
) -> Result<Vec<HookRunRecord>, CoreError> {
    let limit = limit.clamp(1, 200) as i64;
    let rows = match status {
        Some(status) => {
            sqlx::query(
                "SELECT payload_json, status, retry_count, created_at, updated_at \
                 FROM outbox_effects WHERE effect_type = 'run_hook' AND status = ? \
                 ORDER BY created_at DESC, effect_id DESC LIMIT ?",
            )
            .bind(status)
            .bind(limit)
            .fetch_all(storage.read_pool())
            .await?
        }
        None => {
            sqlx::query(
                "SELECT payload_json, status, retry_count, created_at, updated_at \
                 FROM outbox_effects WHERE effect_type = 'run_hook' \
                 ORDER BY created_at DESC, effect_id DESC LIMIT ?",
            )
            .bind(limit)
            .fetch_all(storage.read_pool())
            .await?
        }
    };
    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let payload: Value = row
            .try_get::<String, _>("payload_json")
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(Value::Null);
        let event = payload.get("event").cloned().unwrap_or(Value::Null);
        records.push(HookRunRecord {
            hook_id: payload
                .get("hook_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            event: event
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            event_id: event
                .get("event_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            status: row.try_get("status")?,
            retry_count: row.try_get("retry_count")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }
    Ok(records)
}

/// Bounded string set used by the transition tracker.
#[derive(Clone, Default)]
struct BoundedSet {
    members: HashSet<String>,
    order: VecDeque<String>,
    capacity: usize,
}

impl BoundedSet {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            members: HashSet::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    /// Insert one value and report whether it was new.
    fn insert(&mut self, value: &str) -> bool {
        if self.members.contains(value) {
            return false;
        }
        let owned = value.to_owned();
        self.members.insert(owned.clone());
        self.order.push_back(owned);
        while self.members.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.members.remove(&oldest);
            }
        }
        true
    }

    fn remove(&mut self, value: &str) {
        self.members.remove(value);
        self.order.retain(|item| item != value);
    }
}

/// Bounded status map used by the transition tracker.
#[derive(Clone)]
struct BoundedStatuses<V: Copy> {
    values: HashMap<String, V>,
    order: VecDeque<String>,
    capacity: usize,
}

impl<V: Copy> BoundedStatuses<V> {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            values: HashMap::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    /// Store the new status and return the previous one.
    fn insert(&mut self, key: String, value: V) -> Option<V> {
        let previous = self.values.insert(key.clone(), value);
        if previous.is_none() {
            self.order.push_back(key);
            while self.values.len() > self.capacity {
                if let Some(oldest) = self.order.pop_front() {
                    self.values.remove(&oldest);
                }
            }
        }
        previous
    }

    fn remove(&mut self, key: &str) {
        self.values.remove(key);
    }
}

/// Archived-flag set that reports true only when the flag changes.
#[derive(Clone, Default)]
struct ArchivedSet {
    known: HashSet<String>,
    members: HashSet<String>,
    order: VecDeque<String>,
    capacity: usize,
}

impl ArchivedSet {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            known: HashSet::new(),
            members: HashSet::new(),
            order: VecDeque::new(),
            capacity,
        }
    }

    /// Record the flag and return true only for an observed false-to-true transition.
    ///
    /// The first observation of a thread never raises an event: after a restart the tracker does
    /// not know whether an already-archived thread was archived before the process started.
    fn note(&mut self, key: &str, archived: bool) -> bool {
        if !self.known.contains(key) {
            let owned = key.to_owned();
            self.known.insert(owned.clone());
            self.order.push_back(owned.clone());
            if archived {
                self.members.insert(owned);
            }
            while self.known.len() > self.capacity {
                if let Some(oldest) = self.order.pop_front() {
                    self.known.remove(&oldest);
                    self.members.remove(&oldest);
                }
            }
            return false;
        }
        if archived {
            self.members.insert(key.to_owned())
        } else {
            self.members.remove(key);
            false
        }
    }

    fn remove(&mut self, key: &str) {
        self.known.remove(key);
        self.members.remove(key);
    }
}

/// Last observed state of each thread.
///
/// The tracker is in-memory and starts empty on every host start. After a restart the first
/// archived-state observation of a thread records only a baseline and emits no `thread.archived`,
/// while a first `ThreadUpdated` for an unseen thread reports `thread.status_changed` with
/// `from: null`.
#[derive(Clone)]
struct HookTracker {
    statuses: BoundedStatuses<ThreadStatus>,
    workspaces: BoundedStatuses<WorkspaceStatus>,
    archived: ArchivedSet,
    submitted_turns: BoundedSet,
    terminal_turns: BoundedSet,
    background_started: BoundedSet,
    background_finished: BoundedSet,
}

impl Default for HookTracker {
    fn default() -> Self {
        Self {
            statuses: BoundedStatuses::with_capacity(TRACKER_CAPACITY),
            workspaces: BoundedStatuses::with_capacity(TRACKER_CAPACITY),
            archived: ArchivedSet::with_capacity(TRACKER_CAPACITY),
            submitted_turns: BoundedSet::with_capacity(TRACKER_CAPACITY),
            terminal_turns: BoundedSet::with_capacity(TRACKER_CAPACITY),
            background_started: BoundedSet::with_capacity(TRACKER_CAPACITY),
            background_finished: BoundedSet::with_capacity(TRACKER_CAPACITY),
        }
    }
}

/// Transaction-local copy of the transition tracker.
///
/// A command derives its events from this copy and advances it, but the shared tracker of the
/// registry only changes once the command transaction committed. A rolled-back or failed
/// transaction therefore leaves the previous observations untouched, so the same command can
/// derive its transitions again when it is retried.
pub(crate) struct HookTrackerView {
    tracker: HookTracker,
    /// Held from [`HookRegistry::begin_tracker_view`] until commit or drop, serializing this
    /// transaction against detached derivations that could otherwise write a stale snapshot back.
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use braid_protocol::browser::{
        BrowserApproval, BrowserApprovalActionKind, BrowserApprovalStatus, BrowserDownload,
        BrowserDownloadProgress, BrowserSession, BrowserSubagentStep,
    };
    use braid_protocol::domain::{
        ActionApproval, ActionApprovalStatus, Approval, ApprovalRequest, ApprovalStatus,
        BackgroundTaskSummary, CheckpointRecord, MergeConflict, RestoreMode, SubagentItem,
        SubagentItemKind, SubagentRun, SubagentStatus, Thread, ToolCallProgress, Turn, Workspace,
        WorkspaceSetupGate,
    };
    use braid_protocol::host::ProviderSummary;
    use braid_protocol::http::{PullRequestRecord, RemoteHostSummary};
    use braid_protocol::rpc::TurnHotSnapshot;

    fn thread(id: &str, status: ThreadStatus) -> Thread {
        Thread {
            thread_id: id.to_owned(),
            status,
            ..Thread::default()
        }
    }

    fn registry() -> Arc<HookRegistry> {
        HookRegistry::new(
            Vec::new(),
            Some("host-test".to_owned()),
            PathBuf::from("/tmp"),
        )
    }

    fn approval(kind: ApprovalKind) -> Approval {
        Approval {
            approval_id: "a1".to_owned(),
            thread_id: "t1".to_owned(),
            turn_id: "turn1".to_owned(),
            kind,
            status: ApprovalStatus::Pending,
            request: ApprovalRequest::default(),
            decision: None,
            resolved_by_client: None,
            created_at: 1,
            resolved_at: None,
            subagent_id: None,
            agent_team_worker_id: None,
        }
    }

    #[test]
    fn derives_status_idle_and_archive_events() {
        let registry = registry();
        let mut first = thread("t1", ThreadStatus::Working);
        first.archived_at = None;
        let events =
            registry.derive_events("t1:1", &ServerEvent::ThreadUpdated { thread: first }, 10);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, HookEventKind::ThreadStatusChanged);

        let idle = thread("t1", ThreadStatus::Idle);
        let events =
            registry.derive_events("t1:2", &ServerEvent::ThreadUpdated { thread: idle }, 20);
        let kinds: Vec<_> = events.iter().map(|event| event.event).collect();
        assert_eq!(
            kinds,
            vec![
                HookEventKind::ThreadStatusChanged,
                HookEventKind::ThreadIdle
            ]
        );

        let mut archived = thread("t1", ThreadStatus::Idle);
        archived.archived_at = Some(30);
        let events =
            registry.derive_events("t1:3", &ServerEvent::ThreadUpdated { thread: archived }, 30);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, HookEventKind::ThreadArchived);
    }

    #[test]
    fn dedupes_prompt_and_terminal_turn_events() {
        let registry = registry();
        let turn = Turn {
            turn_id: "turn1".to_owned(),
            thread_id: "t1".to_owned(),
            ordinal: 1,
            status: TurnStatus::Queued,
            ..Turn::default()
        };
        let queued =
            registry.derive_events("t1:1", &ServerEvent::TurnQueued { turn: turn.clone() }, 10);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].event, HookEventKind::PromptSubmitted);

        let mut running = turn;
        running.status = TurnStatus::Running;
        let started_events = registry.derive_events(
            "t1:2",
            &ServerEvent::TurnStarted {
                turn: running.clone(),
            },
            20,
        );
        let kinds: Vec<_> = started_events.iter().map(|event| event.event).collect();
        assert_eq!(kinds, vec![HookEventKind::TurnStarted]);

        let mut completed = running;
        completed.status = TurnStatus::Completed;
        let first = registry.derive_events(
            "t1:3",
            &ServerEvent::TurnCompleted {
                turn: completed.clone(),
            },
            30,
        );
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].event, HookEventKind::TurnEnded);
        let duplicate =
            registry.derive_events("t1:4", &ServerEvent::TurnUpdated { turn: completed }, 40);
        assert!(duplicate.is_empty());
    }

    #[test]
    fn delegation_record_turn_derives_no_turn_ended_or_notification() {
        let registry = registry();
        let turn = Turn {
            turn_id: "turn-delegation".to_owned(),
            thread_id: "t1".to_owned(),
            ordinal: 1,
            status: TurnStatus::Completed,
            origin: Some(TurnOrigin::DelegationRecord),
            ..Turn::default()
        };
        let completed = registry.derive_events(
            "t1:1",
            &ServerEvent::TurnCompleted { turn: turn.clone() },
            10,
        );
        assert!(
            completed.is_empty(),
            "a delegation record must not derive turn.ended: {completed:?}"
        );
        let updated =
            registry.derive_events("t1:2", &ServerEvent::TurnUpdated { turn: turn.clone() }, 20);
        assert!(
            updated.is_empty(),
            "a delegation record update must not derive turn.ended: {updated:?}"
        );
        assert!(
            notification_hook_event_id(&ServerEvent::TurnCompleted { turn: turn.clone() }, 1,)
                .is_none(),
            "a delegation record must not carry a notification identity"
        );
        assert!(
            notification_hook_event_id(&ServerEvent::TurnUpdated { turn }, 2).is_none(),
            "a delegation record update must not carry a notification identity"
        );
    }

    #[test]
    fn resumed_turn_started_rearms_terminal_notification() {
        let registry = registry();
        let interrupted = registry.derive_events(
            "t1:1",
            &ServerEvent::TurnInterrupted {
                thread_id: "t1".to_owned(),
                turn_id: "turn1".to_owned(),
            },
            10,
        );
        assert_eq!(interrupted.len(), 1);
        assert_eq!(interrupted[0].data["outcome"], "interrupted");

        let resumed = registry.derive_events(
            "t1:2",
            &ServerEvent::TurnStarted {
                turn: Turn {
                    turn_id: "turn1".to_owned(),
                    thread_id: "t1".to_owned(),
                    status: TurnStatus::Running,
                    ..Turn::default()
                },
            },
            20,
        );
        assert!(
            resumed
                .iter()
                .any(|event| event.event == HookEventKind::TurnStarted)
        );

        let mut completed = Turn {
            turn_id: "turn1".to_owned(),
            thread_id: "t1".to_owned(),
            status: TurnStatus::Completed,
            ..Turn::default()
        };
        let ended = registry.derive_events(
            "t1:3",
            &ServerEvent::TurnCompleted {
                turn: completed.clone(),
            },
            30,
        );
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].event, HookEventKind::TurnEnded);
        assert_eq!(ended[0].data["outcome"], "completed");

        completed.status = TurnStatus::Failed;
        let duplicate =
            registry.derive_events("t1:4", &ServerEvent::TurnUpdated { turn: completed }, 40);
        assert!(duplicate.is_empty());
    }

    #[test]
    fn maps_question_and_tool_approvals_to_distinct_events() {
        let registry = registry();
        let tool = registry.derive_events(
            "t1:1",
            &ServerEvent::ApprovalRequested {
                approval: approval(ApprovalKind::ToolApproval),
            },
            10,
        );
        assert_eq!(tool[0].event, HookEventKind::ApprovalWaiting);
        let question = registry.derive_events(
            "t1:2",
            &ServerEvent::ApprovalRequested {
                approval: approval(ApprovalKind::UserInputQuestion),
            },
            20,
        );
        assert_eq!(question[0].event, HookEventKind::QuestionWaiting);
    }

    #[test]
    fn notification_hook_event_ids_are_kind_qualified_stable_and_deduplicate_progress() {
        let pending = approval(ApprovalKind::ToolApproval);
        assert_eq!(
            notification_hook_event_id(
                &ServerEvent::ApprovalRequested {
                    approval: pending.clone(),
                },
                7,
            )
            .as_deref(),
            Some("approval.waiting:a1:pending")
        );
        let mut question = approval(ApprovalKind::UserInputQuestion);
        question.approval_id = "q1".to_owned();
        assert_eq!(
            notification_hook_event_id(&ServerEvent::ApprovalRequested { approval: question }, 8,)
                .as_deref(),
            Some("question.waiting:q1:pending")
        );
        let mut resolved = pending;
        resolved.status = ApprovalStatus::Approved;
        assert_eq!(
            notification_hook_event_id(&ServerEvent::ApprovalResolved { approval: resolved }, 8,)
                .as_deref(),
            Some("approval.resolved:a1:approved")
        );

        let action = ActionApproval {
            approval_id: "aa1".to_owned(),
            status: ActionApprovalStatus::Pending,
            ..ActionApproval::default()
        };
        assert_eq!(
            notification_hook_event_id(
                &ServerEvent::ActionApprovalRequested {
                    approval: action.clone(),
                    workspace_id: "ws1".to_owned(),
                    pty_session_id: None,
                },
                9,
            )
            .as_deref(),
            Some("action_approval.waiting:aa1:pending")
        );
        assert_eq!(
            notification_hook_event_id(
                &ServerEvent::ActionApprovalResolved {
                    approval: action,
                    workspace_id: "ws1".to_owned(),
                    pty_session_id: None,
                },
                10,
            )
            .as_deref(),
            Some("action_approval.resolved:aa1:pending")
        );

        let browser = browser_approval(BrowserApprovalStatus::Pending);
        assert_eq!(
            notification_hook_event_id(
                &ServerEvent::BrowserApprovalRequested {
                    approval: browser.clone(),
                },
                11,
            )
            .as_deref(),
            Some("browser_approval.waiting:bs1:ba1:pending")
        );
        let mut approved = browser;
        approved.status = BrowserApprovalStatus::Approved;
        assert_eq!(
            notification_hook_event_id(
                &ServerEvent::BrowserApprovalResolved { approval: approved },
                12,
            )
            .as_deref(),
            Some("browser_approval.resolved:bs1:ba1:approved")
        );

        assert_eq!(
            notification_hook_event_id(
                &ServerEvent::AuthRequired {
                    thread_id: "t1".to_owned(),
                    provider: "codex".to_owned(),
                    message: "expired".to_owned(),
                },
                13,
            )
            .as_deref(),
            Some("auth.required:t1:codex:13")
        );

        let mut turn = Turn {
            turn_id: "u1".to_owned(),
            thread_id: "t1".to_owned(),
            status: TurnStatus::Completed,
            ..Turn::default()
        };
        assert_eq!(
            notification_hook_event_id(&ServerEvent::TurnCompleted { turn: turn.clone() }, 14,)
                .as_deref(),
            Some("turn.ended:t1:u1:completed")
        );
        assert_eq!(
            notification_hook_event_id(&ServerEvent::TurnUpdated { turn: turn.clone() }, 15,)
                .as_deref(),
            Some("turn.ended:t1:u1:completed"),
            "a terminal turn update shares the completion identity"
        );
        turn.status = TurnStatus::Running;
        assert!(
            notification_hook_event_id(&ServerEvent::TurnUpdated { turn }, 16).is_none(),
            "non-terminal turn updates are not notifiable"
        );
        assert_eq!(
            notification_hook_event_id(
                &ServerEvent::TurnInterrupted {
                    thread_id: "t1".to_owned(),
                    turn_id: "u1".to_owned(),
                },
                17,
            )
            .as_deref(),
            Some("turn.ended:t1:u1:interrupted")
        );

        let running = background_task("task-1", BackgroundTaskStatus::Running);
        let first_progress = notification_hook_event_id(
            &ServerEvent::BackgroundTaskUpdated {
                task: running.clone(),
            },
            18,
        );
        let second_progress =
            notification_hook_event_id(&ServerEvent::BackgroundTaskUpdated { task: running }, 19);
        assert_eq!(
            first_progress.as_deref(),
            Some("background_task.started:task-1")
        );
        assert_eq!(
            first_progress, second_progress,
            "repeated running progress must keep one started identity"
        );
        let failed = background_task("task-1", BackgroundTaskStatus::Failed);
        assert_eq!(
            notification_hook_event_id(&ServerEvent::BackgroundTaskUpdated { task: failed }, 20)
                .as_deref(),
            Some("background_task.finished:task-1:failed")
        );

        let blocked = |seq| {
            notification_hook_event_id(
                &ServerEvent::AgentTeamGuardrailBlocked {
                    worker_id: "run-1".to_owned(),
                    reason: "policy".to_owned(),
                    detail: "blocked write".to_owned(),
                },
                seq,
            )
        };
        assert_eq!(
            blocked(21).as_deref(),
            Some("agent_team.guardrail_blocked:run-1:policy:21")
        );
        assert_eq!(blocked(21), blocked(21));
        assert_ne!(blocked(21), blocked(22));

        let streaming = [
            ServerEvent::TextDelta {
                thread_id: "t1".to_owned(),
                turn_id: "u1".to_owned(),
                delta_seq: 1,
                text: "x".to_owned(),
                segment_id: None,
            },
            ServerEvent::ToolProgress {
                thread_id: "t1".to_owned(),
                turn_id: "u1".to_owned(),
                progress: ToolCallProgress::default(),
            },
            ServerEvent::TurnStarted {
                turn: Turn::default(),
            },
            ServerEvent::ThreadCreated {
                thread: Thread::default(),
            },
        ];
        for event in streaming {
            assert!(
                notification_hook_event_id(&event, 30).is_none(),
                "{event:?} must stay non-notifiable"
            );
        }
    }

    #[test]
    fn parses_valid_hooks_and_rejects_invalid_documents() {
        let valid = r#"
[[hooks]]
id = "notify-approval"
event = "approval.waiting"
command = "/usr/bin/true"
args = ["--title", "Approval"]
cwd = "thread"
timeout_secs = 5
enabled = true

[hooks.env]
BRAID_NOTIFY = "1"
"#;
        let specs = parse_hooks(valid, Path::new("hooks.toml")).expect("valid hooks");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].id, "notify-approval");
        assert!(specs[0].event.matches(HookEventKind::ApprovalWaiting));
        assert_eq!(specs[0].cwd, HookCwd::Thread);
        assert_eq!(specs[0].timeout, Duration::from_secs(5));

        let unknown = r#"
[[hooks]]
id = "bad"
event = "tool.completed"
command = "/usr/bin/true"
"#;
        assert!(parse_hooks(unknown, Path::new("hooks.toml")).is_err());

        let duplicate = r#"
[[hooks]]
id = "same"
event = "turn.ended"
command = "/usr/bin/true"

[[hooks]]
id = "same"
event = "turn.started"
command = "/usr/bin/true"
"#;
        assert!(parse_hooks(duplicate, Path::new("hooks.toml")).is_err());

        let relative = r#"
[[hooks]]
id = "bad-cwd"
event = "turn.ended"
command = "/usr/bin/true"
cwd = "relative/path"
"#;
        assert!(parse_hooks(relative, Path::new("hooks.toml")).is_err());
    }

    #[test]
    fn parses_the_checked_in_example() {
        let specs = parse_hooks(
            include_str!("../../../../hooks.example.toml"),
            Path::new("hooks.example.toml"),
        )
        .expect("example hooks");
        assert!(specs.iter().any(|spec| spec.id == "notify-approval"));
        assert!(specs.iter().any(|spec| spec.id == "lint-after-turn"));
    }

    #[tokio::test]
    async fn runs_a_command_with_json_on_stdin() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target = dir.path().join("event.json");
        let spec = HookSpec {
            id: "capture".to_owned(),
            event: HookEventKind::ApprovalWaiting.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "cat > event.json".to_owned()],
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        };
        let event = sample_event(HookEventKind::ApprovalWaiting, None);
        let outcome = run_hook_command(
            &spec,
            &event,
            dir.path(),
            &crate::proxy::ProxyEnv::default(),
        )
        .await
        .expect("hook runs");
        assert!(outcome.success());
        let captured = std::fs::read_to_string(&target).expect("captured event");
        let parsed: Value = serde_json::from_str(&captured).expect("captured JSON");
        assert_eq!(parsed["event"], "approval.waiting");
        assert_eq!(parsed["hook_version"], "braid.hook.v1");
    }

    #[tokio::test]
    async fn reports_timeout_and_non_zero_exit() {
        let dir = tempfile::tempdir().expect("temp dir");
        let event = sample_event(HookEventKind::TurnEnded, None);
        let slow = HookSpec {
            id: "slow".to_owned(),
            event: HookEventKind::TurnEnded.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "sleep 2".to_owned()],
            cwd: HookCwd::Host,
            timeout: Duration::from_millis(200),
            env: BTreeMap::new(),
            enabled: true,
        };
        let error = run_hook_command(
            &slow,
            &event,
            dir.path(),
            &crate::proxy::ProxyEnv::default(),
        )
        .await
        .expect_err("timeout");
        assert!(error.contains("timed out"));

        let failing = HookSpec {
            id: "failing".to_owned(),
            event: HookEventKind::TurnEnded.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "exit 7".to_owned()],
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        };
        let outcome = run_hook_command(
            &failing,
            &event,
            dir.path(),
            &crate::proxy::ProxyEnv::default(),
        )
        .await
        .expect("command ran");
        assert!(!outcome.success());
        assert_eq!(outcome.status, Some(7));
    }

    #[tokio::test]
    async fn enqueues_one_deduplicated_effect_per_matching_hook() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = Storage::open(crate::storage::StorageConfig {
            data_dir: dir.path().to_path_buf(),
            ..crate::storage::StorageConfig::default()
        })
        .await
        .expect("storage");
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let spec = HookSpec {
            id: "waiting".to_owned(),
            event: HookEventKind::ApprovalWaiting.into(),
            when: HookCondition::default(),
            command: "/usr/bin/true".to_owned(),
            args: Vec::new(),
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        };
        let registry = HookRegistry::new(vec![spec], None, dir.path().to_path_buf());
        let event = ServerEvent::ApprovalRequested {
            approval: approval(ApprovalKind::ToolApproval),
        };
        for seq in [1_i64, 1] {
            let mut transaction = storage.write_pool().begin().await.expect("transaction");
            let mut tracker = registry.begin_tracker_view().await;
            let derived = registry
                .enqueue_in_tx(
                    &mut transaction,
                    &outbox,
                    &mut tracker,
                    "t1",
                    seq,
                    &event,
                    10,
                )
                .await
                .expect("enqueue");
            assert_eq!(derived.len(), 1);
            transaction.commit().await.expect("commit");
            registry.commit_tracker_view(tracker);
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'run_hook'",
        )
        .fetch_one(storage.read_pool())
        .await
        .expect("count");
        assert_eq!(count, 1);
    }

    fn approval_waiting_spec(id: &str) -> HookSpec {
        HookSpec {
            id: id.to_owned(),
            event: HookEventKind::ApprovalWaiting.into(),
            when: HookCondition::default(),
            command: "/usr/bin/true".to_owned(),
            args: Vec::new(),
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        }
    }

    async fn test_storage(dir: &tempfile::TempDir) -> Storage {
        Storage::open(crate::storage::StorageConfig {
            data_dir: dir.path().to_path_buf(),
            ..crate::storage::StorageConfig::default()
        })
        .await
        .expect("storage")
    }

    async fn run_hook_effect_count(storage: &Storage) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM outbox_effects WHERE effect_type = 'run_hook'")
            .fetch_one(storage.read_pool())
            .await
            .expect("count")
    }

    #[tokio::test]
    async fn replace_specs_keeps_tracker_and_subscription() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let registry = HookRegistry::new(
            Vec::new(),
            Some("host-test".to_owned()),
            dir.path().to_path_buf(),
        );
        let mut subscriber = registry.subscribe_events();

        let working = thread("t1", ThreadStatus::Working);
        let observed =
            registry.derive_events("t1:1", &ServerEvent::ThreadUpdated { thread: working }, 10);
        assert!(
            observed
                .iter()
                .any(|event| event.event == HookEventKind::ThreadStatusChanged)
        );
        let idle = thread("t1", ThreadStatus::Idle);
        let observed = registry.derive_events(
            "t1:2",
            &ServerEvent::ThreadUpdated {
                thread: idle.clone(),
            },
            20,
        );
        assert!(
            observed
                .iter()
                .any(|event| event.event == HookEventKind::ThreadIdle)
        );

        registry
            .replace_specs(vec![approval_waiting_spec("waiting")])
            .expect("replace specs");
        assert_eq!(registry.specs().len(), 1);
        assert_eq!(
            registry.spec("waiting").map(|spec| spec.event),
            Some(HookEventKind::ApprovalWaiting.into())
        );

        let duplicate =
            registry.derive_events("t1:3", &ServerEvent::ThreadUpdated { thread: idle }, 30);
        assert!(
            duplicate.is_empty(),
            "tracker state must survive spec replacement"
        );

        let duplicate_specs = vec![approval_waiting_spec("same"), approval_waiting_spec("same")];
        assert!(registry.replace_specs(duplicate_specs).is_err());
        let mut invalid_id = approval_waiting_spec("ok");
        invalid_id.id = "bad:id".to_owned();
        assert!(
            registry.replace_specs(vec![invalid_id]).is_err(),
            "replace_specs must reject ids outside the hooks document charset"
        );
        let mut long_id = approval_waiting_spec("ok");
        long_id.id = "x".repeat(MAX_HOOK_ID_LEN + 1);
        assert!(
            registry.replace_specs(vec![long_id]).is_err(),
            "replace_specs must bound hook id length"
        );
        let mut empty_command = approval_waiting_spec("ok");
        empty_command.command = "   ".to_owned();
        assert!(
            registry.replace_specs(vec![empty_command]).is_err(),
            "replace_specs must reject an empty command"
        );
        assert_eq!(
            registry.specs().len(),
            1,
            "a rejected replacement keeps the previous specs"
        );

        let requested = ServerEvent::ApprovalRequested {
            approval: approval(ApprovalKind::ToolApproval),
        };
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut tracker = registry.begin_tracker_view().await;
        let derived = registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut tracker,
                "t1",
                1,
                &requested,
                40,
            )
            .await
            .expect("enqueue");
        transaction.commit().await.expect("commit");
        registry.commit_tracker_view(tracker);
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].event, HookEventKind::ApprovalWaiting);
        assert!(
            subscriber.try_recv().is_err(),
            "enqueueing inside a transaction must not publish before commit"
        );
        registry.publish_events(&derived);
        assert_eq!(
            subscriber.try_recv().expect("published event").event,
            HookEventKind::ApprovalWaiting
        );
        assert_eq!(run_hook_effect_count(&storage).await, 1);

        registry.replace_specs(Vec::new()).expect("clear specs");
        let resolved = ServerEvent::ApprovalResolved {
            approval: approval(ApprovalKind::ToolApproval),
        };
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut tracker = registry.begin_tracker_view().await;
        let derived = registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut tracker,
                "t1",
                2,
                &resolved,
                50,
            )
            .await
            .expect("enqueue");
        transaction.commit().await.expect("commit");
        registry.commit_tracker_view(tracker);
        assert_eq!(derived.len(), 1);
        registry.publish_events(&derived);
        assert_eq!(
            subscriber.try_recv().expect("published event").event,
            HookEventKind::ApprovalResolved
        );
        assert_eq!(
            run_hook_effect_count(&storage).await,
            1,
            "replaced specs must control external matching"
        );
    }

    #[tokio::test]
    async fn hot_reload_validates_atomically_and_keeps_old_file_and_specs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = hooks_path(dir.path());
        let initial = r#"
[[hooks]]
id = "initial"
event = "approval.waiting"
command = "/usr/bin/true"
"#;
        fs::write(&path, initial).expect("write initial hooks");
        let registry = HookRegistry::new(
            parse_hooks(initial, &path).expect("initial specs"),
            Some("host-test".to_owned()),
            dir.path().to_path_buf(),
        );
        let mut subscriber = registry.subscribe_events();

        let working = thread("t1", ThreadStatus::Working);
        let observed =
            registry.derive_events("t1:1", &ServerEvent::ThreadUpdated { thread: working }, 10);
        assert_eq!(observed.len(), 1);

        let reloaded = r#"
[[hooks]]
id = "reloaded"
event = "turn.*"
command = "/usr/bin/true"
when = { outcome = "completed" }
"#;
        let specs = registry
            .write_and_replace(&path, reloaded)
            .expect("valid candidate applies");
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].id, "reloaded");
        assert_eq!(fs::read_to_string(&path).expect("file"), reloaded);
        assert_eq!(registry.specs(), specs);
        assert_eq!(registry.spec("initial").map(|spec| spec.id), None);

        let idle = thread("t1", ThreadStatus::Idle);
        let observed = registry.derive_events(
            "t1:2",
            &ServerEvent::ThreadUpdated {
                thread: idle.clone(),
            },
            20,
        );
        assert!(
            observed
                .iter()
                .any(|event| event.event == HookEventKind::ThreadIdle),
            "hot reload must keep the transition tracker"
        );
        let duplicate =
            registry.derive_events("t1:3", &ServerEvent::ThreadUpdated { thread: idle }, 30);
        assert!(duplicate.is_empty(), "hot reload must keep dedupe state");
        registry.publish_events(&observed);
        let mut published = Vec::new();
        while let Ok(event) = subscriber.try_recv() {
            published.push(event.event);
        }
        assert!(
            published.contains(&HookEventKind::ThreadIdle),
            "hot reload must keep the built-in subscription channel open: {published:?}"
        );

        let after_valid = fs::read_to_string(&path).expect("valid file");
        for doc in [
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.finish\"\ncommand = \"/usr/bin/true\"\n",
            "[[hooks]]\nid = \"same\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n\n[[hooks]]\nid = \"same\"\nevent = \"turn.started\"\ncommand = \"/usr/bin/true\"\n",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nwhen = { nope = \"x\" }\n",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nunknown = 1\n",
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\ncwd = \"relative\"\n",
        ] {
            let error = registry
                .write_and_replace(&path, doc)
                .expect_err("invalid candidate must fail");
            assert!(
                matches!(error, CoreError::InvalidInput(_)),
                "validation must fail closed: {error:?}"
            );
            assert_eq!(
                fs::read_to_string(&path).expect("old file"),
                after_valid,
                "a rejected candidate must not modify the file"
            );
            assert_eq!(
                registry
                    .specs()
                    .iter()
                    .map(|spec| spec.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["reloaded"],
                "a rejected candidate must keep the active specs"
            );
        }

        fs::write(
            &path,
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\nwhen = { outcome = \"\" }\n",
        )
        .expect("invalid external edit");
        assert!(
            registry.reload_file(&path).is_err(),
            "an invalid on-disk edit must be rejected"
        );
        assert_eq!(
            registry
                .specs()
                .iter()
                .map(|spec| spec.id.as_str())
                .collect::<Vec<_>>(),
            vec!["reloaded"],
            "a failed reload must keep the previous active specs"
        );

        fs::write(&path, reloaded).expect("valid external edit");
        registry.reload_file(&path).expect("valid reload");
        let missing_parent = dir.path().join("missing").join("hooks.toml");
        assert!(
            registry
                .write_and_replace(&missing_parent, reloaded)
                .is_err(),
            "a failed write must be reported"
        );
        assert_eq!(
            registry
                .specs()
                .iter()
                .map(|spec| spec.id.as_str())
                .collect::<Vec<_>>(),
            vec!["reloaded"],
            "a failed write must keep the active specs"
        );
    }

    #[test]
    fn concurrent_reads_and_hot_reloads_stay_consistent() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = hooks_path(dir.path());
        let initial =
            "[[hooks]]\nid = \"initial\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n";
        fs::write(&path, initial).expect("write initial");
        let registry = HookRegistry::new(
            parse_hooks(initial, &path).expect("initial specs"),
            Some("host-test".to_owned()),
            dir.path().to_path_buf(),
        );
        let mut handles = Vec::new();
        for worker in 0..4 {
            let registry = registry.clone();
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                for round in 0..30 {
                    let doc = format!(
                        "[[hooks]]\nid = \"hook-{worker}-{round}\"\nevent = \"turn.*\"\ncommand = \"/usr/bin/true\"\n"
                    );
                    registry
                        .write_and_replace(&path, &doc)
                        .expect("concurrent write_and_replace");
                    let _ = registry.specs();
                    registry.reload_file(&path).expect("concurrent reload_file");
                }
            }));
        }
        let reader = {
            let registry = registry.clone();
            std::thread::spawn(move || {
                for _ in 0..200 {
                    let _ = registry.specs();
                    let _ = registry.spec("initial");
                }
            })
        };
        for handle in handles {
            handle.join().expect("writer thread");
        }
        reader.join().expect("reader thread");

        let on_disk = parse_hooks(&fs::read_to_string(&path).expect("final file"), &path)
            .expect("final file parses");
        let active = registry.specs();
        assert_eq!(
            active
                .iter()
                .map(|spec| spec.id.as_str())
                .collect::<Vec<_>>(),
            on_disk
                .iter()
                .map(|spec| spec.id.as_str())
                .collect::<Vec<_>>(),
            "the active specs must match the atomically written file after concurrent reloads"
        );
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "no temporary hook files may remain");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hot_reload_skips_removed_renamed_and_mismatched_in_flight_hooks() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let removed_spec = HookSpec {
            id: "removed".to_owned(),
            event: HookEventKind::TurnEnded.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "printf ran > removed.txt".to_owned()],
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        };
        let stable_spec = HookSpec {
            id: "stable".to_owned(),
            event: HookEventKind::TurnEnded.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "printf ran > stable-old.txt".to_owned()],
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        };
        let registry = HookRegistry::new(
            vec![removed_spec, stable_spec],
            None,
            dir.path().to_path_buf(),
        );
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        outbox.register(
            "run_hook",
            Arc::new(RunHookHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                hooks: registry.clone(),
            }),
        );
        let event = hook_event(
            HookEventKind::TurnEnded,
            Some("t1"),
            json!({ "outcome": "completed" }),
        );
        outbox
            .enqueue(
                "run_hook",
                Some("removed-key"),
                json!({ "hook_id": "removed", "event": event }),
                0,
            )
            .await
            .expect("enqueue removed");
        outbox
            .enqueue(
                "run_hook",
                Some("stable-key"),
                json!({ "hook_id": "stable", "event": event }),
                0,
            )
            .await
            .expect("enqueue stable");

        let changed = HookSpec {
            id: "stable".to_owned(),
            event: HookEventKind::TurnEnded.into(),
            when: HookCondition {
                outcome: Some("failed".to_owned()),
                ..HookCondition::default()
            },
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "printf ran > stable-new.txt".to_owned()],
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        };
        let renamed = HookSpec {
            id: "renamed".to_owned(),
            event: HookEventKind::TurnEnded.into(),
            when: HookCondition::default(),
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "printf ran > renamed.txt".to_owned()],
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        };
        registry
            .replace_specs(vec![changed, renamed])
            .expect("replace after enqueue");

        assert!(
            outbox
                .run_once(crate::now_ms())
                .await
                .expect("run removed")
                .is_some()
        );
        assert!(
            outbox
                .run_once(crate::now_ms())
                .await
                .expect("run mismatched")
                .is_some()
        );
        for name in [
            "removed.txt",
            "renamed.txt",
            "stable-old.txt",
            "stable-new.txt",
        ] {
            assert!(
                !dir.path().join(name).exists(),
                "a reloaded or mismatched hook must not run `{name}`"
            );
        }
    }

    #[tokio::test]
    async fn builtin_subscriber_does_not_block_or_fail_command() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let registry = HookRegistry::new(Vec::new(), None, dir.path().to_path_buf());

        let dropped = registry.subscribe_events();
        drop(dropped);

        let mut stalled = registry.subscribe_events();
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut working_view = registry.begin_tracker_view().await;
        let derived = registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut working_view,
                "t1",
                1,
                &ServerEvent::ThreadUpdated {
                    thread: thread("t1", ThreadStatus::Working),
                },
                10,
            )
            .await
            .expect("derive");
        for _ in 0..(EVENT_SUBSCRIBER_CAPACITY + 8) {
            registry.publish_events(&derived);
        }
        transaction
            .commit()
            .await
            .expect("commit succeeds with a stalled subscriber");
        registry.commit_tracker_view(working_view);
        assert!(matches!(
            stalled.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
        ));

        let mut rollback_subscriber = registry.subscribe_events();
        let mut rolled_back = storage.write_pool().begin().await.expect("transaction");
        let mut rollback_view = registry.begin_tracker_view().await;
        let rolled_back_event = registry
            .enqueue_in_tx(
                &mut rolled_back,
                &outbox,
                &mut rollback_view,
                "t1",
                2,
                &ServerEvent::ThreadUpdated {
                    thread: thread("t1", ThreadStatus::Idle),
                },
                20,
            )
            .await
            .expect("derive");
        rolled_back.rollback().await.expect("rollback");
        drop(rollback_view);
        assert!(matches!(
            rollback_subscriber.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));

        // The rolled-back transition must stay derivable: the tracker only advances on commit.
        let mut retried = storage.write_pool().begin().await.expect("transaction");
        let mut retry_view = registry.begin_tracker_view().await;
        let retried_event = registry
            .enqueue_in_tx(
                &mut retried,
                &outbox,
                &mut retry_view,
                "t1",
                2,
                &ServerEvent::ThreadUpdated {
                    thread: thread("t1", ThreadStatus::Idle),
                },
                25,
            )
            .await
            .expect("derive retry");
        retried.commit().await.expect("commit retry");
        registry.commit_tracker_view(retry_view);
        assert!(
            retried_event
                .iter()
                .any(|event| event.event == HookEventKind::ThreadIdle),
            "a rolled-back transaction must not suppress the retried derivation"
        );

        let mut committed = storage.write_pool().begin().await.expect("transaction");
        let mut approved_view = registry.begin_tracker_view().await;
        let approved = registry
            .enqueue_in_tx(
                &mut committed,
                &outbox,
                &mut approved_view,
                "t1",
                3,
                &ServerEvent::ApprovalRequested {
                    approval: approval(ApprovalKind::ToolApproval),
                },
                30,
            )
            .await
            .expect("derive");
        committed.commit().await.expect("commit");
        registry.commit_tracker_view(approved_view);
        let mut fresh = registry.subscribe_events();
        registry.publish_events(&approved);
        assert_eq!(
            fresh.try_recv().expect("fresh subscriber receives").event,
            HookEventKind::ApprovalWaiting
        );
        assert_eq!(
            rolled_back_event[0].event,
            HookEventKind::ThreadStatusChanged
        );
    }

    #[test]
    fn detached_event_ids_are_stable_per_identity_and_unique_for_repeats() {
        let updated = workspace(WorkspaceStatus::Active);
        let mut later = updated.clone();
        later.updated_at = updated.updated_at + 1;
        let first = ServerEvent::WorkspaceUpdated {
            workspace: updated.clone(),
        };
        let repeat = ServerEvent::WorkspaceUpdated { workspace: updated };
        let other = ServerEvent::WorkspaceUpdated { workspace: later };
        let first_id = detached_event_id(&first).expect("workspace update id");
        assert_eq!(
            detached_event_id(&repeat).as_deref(),
            Some(first_id.as_str())
        );
        assert_ne!(
            detached_event_id(&other).as_deref(),
            Some(first_id.as_str())
        );
        assert!(first_id.starts_with("workspace:ws1:updated:"));

        // Identity changes that do not advance `updated_at` or `status` still get a distinct id.
        let base = workspace(WorkspaceStatus::Active);
        let base_id = detached_event_id(&ServerEvent::WorkspaceUpdated {
            workspace: base.clone(),
        })
        .expect("base workspace id");
        let mut conflicted = base.clone();
        conflicted.merge_conflict = Some(MergeConflict {
            target_branch: "main".to_owned(),
            at: 5,
        });
        let conflict_event = ServerEvent::WorkspaceUpdated {
            workspace: conflicted.clone(),
        };
        let conflict_id = detached_event_id(&conflict_event).expect("conflict workspace id");
        assert_ne!(
            conflict_id, base_id,
            "setting merge_conflict must be distinct"
        );
        let mut cleared = conflicted;
        cleared.merge_conflict = None;
        assert_ne!(
            detached_event_id(&ServerEvent::WorkspaceUpdated { workspace: cleared }).as_deref(),
            Some(conflict_id.as_str()),
            "clearing merge_conflict must be distinct from the conflicted state"
        );
        let mut renamed_branch = base.clone();
        renamed_branch.branch_name = "feature/renamed".to_owned();
        assert_ne!(
            detached_event_id(&ServerEvent::WorkspaceUpdated {
                workspace: renamed_branch,
            })
            .as_deref(),
            Some(base_id.as_str()),
            "a branch rename at the same timestamp must be distinct"
        );
        let mut gated = base.clone();
        gated.setup_gate = WorkspaceSetupGate::Waiting;
        assert_ne!(
            detached_event_id(&ServerEvent::WorkspaceUpdated { workspace: gated }).as_deref(),
            Some(base_id.as_str()),
            "a setup gate change at the same timestamp must be distinct"
        );
        let mut relocated = base;
        relocated.worktree_path = "/tmp/relocated".to_owned();
        relocated.base_branch = Some("release".to_owned());
        assert_ne!(
            detached_event_id(&ServerEvent::WorkspaceUpdated {
                workspace: relocated,
            })
            .as_deref(),
            Some(base_id.as_str()),
            "a worktree or base branch change at the same timestamp must be distinct"
        );

        let mut thread = thread("t1", ThreadStatus::Idle);
        thread.updated_at = 10;
        let thread_event = ServerEvent::ThreadUpdated {
            thread: thread.clone(),
        };
        let thread_id = detached_event_id(&thread_event).expect("thread update id");
        thread.updated_at = 11;
        assert_ne!(
            detached_event_id(&ServerEvent::ThreadUpdated { thread }).as_deref(),
            Some(thread_id.as_str())
        );

        let mut turn = Turn {
            turn_id: "turn1".to_owned(),
            status: TurnStatus::Interrupted,
            ..Turn::default()
        };
        assert!(
            detached_event_id(&ServerEvent::TurnUpdated { turn: turn.clone() }).is_none(),
            "an active turn update carries no stable timestamp and keeps a unique id"
        );
        turn.finished_at = Some(99);
        let turn_id = detached_event_id(&ServerEvent::TurnUpdated { turn: turn.clone() })
            .expect("turn update id");
        assert!(turn_id.contains("turn1"));
        // A later rollback or outcome change keeps a distinct identity even with the same
        // `finished_at` timestamp.
        let mut rolled_back = turn;
        rolled_back.rolled_back_at = Some(120);
        assert_ne!(
            detached_event_id(&ServerEvent::TurnUpdated { turn: rolled_back }).as_deref(),
            Some(turn_id.as_str()),
            "a rollback timestamp at the same finished_at must be distinct"
        );

        let approval = braid_protocol::domain::ActionApproval {
            approval_id: "approval1".to_owned(),
            status: braid_protocol::domain::ActionApprovalStatus::Pending,
            ..Default::default()
        };
        let requested = ServerEvent::ActionApprovalRequested {
            approval: approval.clone(),
            workspace_id: "ws1".to_owned(),
            pty_session_id: None,
        };
        let mut resolved_approval = approval;
        resolved_approval.status = braid_protocol::domain::ActionApprovalStatus::AllowedOnce;
        let resolved = ServerEvent::ActionApprovalResolved {
            approval: resolved_approval,
            workspace_id: "ws1".to_owned(),
            pty_session_id: None,
        };
        assert_eq!(
            detached_event_id(&requested),
            Some("workspace:ws1:action_approval:approval1:pending".to_owned())
        );
        assert_ne!(detached_event_id(&requested), detached_event_id(&resolved));

        let queue = ServerEvent::QueueChanged {
            thread_id: "t1".to_owned(),
            queue_held: true,
            queued_turn_ids: vec!["turn1".to_owned()],
        };
        assert!(
            detached_event_id(&queue).is_none(),
            "queue state can legitimately repeat, so every occurrence keeps a unique id"
        );
    }

    #[tokio::test]
    async fn detached_deterministic_ids_dedupe_retries_but_keep_distinct_events() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let registry = HookRegistry::new(
            vec![
                spec_with(
                    "workspace-updated",
                    "workspace.updated",
                    HookCondition::default(),
                ),
                spec_with("queue-changed", "queue.changed", HookCondition::default()),
            ],
            None,
            dir.path().to_path_buf(),
        );
        let workspace_event = ServerEvent::WorkspaceUpdated {
            workspace: workspace(WorkspaceStatus::Active),
        };
        registry
            .enqueue_detached(&outbox, &workspace_event, 10)
            .await
            .expect("first detached event");
        assert_eq!(run_hook_effect_count(&storage).await, 1);
        // A pending retry dedupes against the same stable event id.
        registry
            .enqueue_detached(&outbox, &workspace_event, 11)
            .await
            .expect("pending retry");
        assert_eq!(run_hook_effect_count(&storage).await, 1);
        // Once the delivery is done, the same logical event still must not run again.
        sqlx::query("UPDATE outbox_effects SET status = 'done' WHERE effect_type = 'run_hook'")
            .execute(storage.write_pool())
            .await
            .expect("mark done");
        registry
            .enqueue_detached(&outbox, &workspace_event, 12)
            .await
            .expect("retry after done");
        assert_eq!(run_hook_effect_count(&storage).await, 1);

        // A different identity field is a different event, not a collision.
        let mut updated = workspace(WorkspaceStatus::Active);
        updated.updated_at = 25;
        registry
            .enqueue_detached(
                &outbox,
                &ServerEvent::WorkspaceUpdated { workspace: updated },
                13,
            )
            .await
            .expect("distinct workspace update");
        assert_eq!(run_hook_effect_count(&storage).await, 2);

        // A state-only event that can legitimately repeat keeps every occurrence.
        let queue = ServerEvent::QueueChanged {
            thread_id: "t1".to_owned(),
            queue_held: true,
            queued_turn_ids: Vec::new(),
        };
        for now in [20, 21] {
            registry
                .enqueue_detached(&outbox, &queue, now)
                .await
                .expect("repeated queue event");
        }
        assert_eq!(
            run_hook_effect_count(&storage).await,
            4,
            "repeated queue state must not be collapsed by deterministic ids"
        );
    }

    #[tokio::test]
    async fn workspace_identity_changes_at_one_timestamp_enqueue_separately_and_retry_idempotently()
    {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let registry = HookRegistry::new(
            vec![spec_with(
                "workspace-updated",
                "workspace.updated",
                HookCondition::default(),
            )],
            None,
            dir.path().to_path_buf(),
        );

        let mut base = workspace(WorkspaceStatus::Active);
        base.updated_at = 50;
        let base_event = ServerEvent::WorkspaceUpdated {
            workspace: base.clone(),
        };

        // Set merge_conflict without moving updated_at or status.
        let mut conflicted = base.clone();
        conflicted.merge_conflict = Some(MergeConflict {
            target_branch: "main".to_owned(),
            at: 51,
        });
        let conflict_event = ServerEvent::WorkspaceUpdated {
            workspace: conflicted.clone(),
        };

        // Clearing the conflict advances updated_at on the real merge/dismiss paths.
        let mut cleared = conflicted;
        cleared.merge_conflict = None;
        cleared.updated_at = 52;
        let cleared_event = ServerEvent::WorkspaceUpdated { workspace: cleared };

        // Branch, setup-gate and worktree/base-branch changes stay at the original timestamp.
        let mut renamed = base.clone();
        renamed.branch_name = "feature/renamed".to_owned();
        let renamed_event = ServerEvent::WorkspaceUpdated { workspace: renamed };
        let mut gated = base.clone();
        gated.setup_gate = WorkspaceSetupGate::Waiting;
        let gated_event = ServerEvent::WorkspaceUpdated { workspace: gated };
        let mut relocated = base.clone();
        relocated.worktree_path = "/tmp/relocated".to_owned();
        relocated.base_branch = Some("release".to_owned());
        let relocated_event = ServerEvent::WorkspaceUpdated {
            workspace: relocated,
        };

        let events = [
            ("base", base_event.clone()),
            ("conflict", conflict_event),
            ("cleared", cleared_event),
            ("renamed", renamed_event),
            ("gated", gated_event),
            ("relocated", relocated_event),
        ];
        let mut ids = HashSet::new();
        for (name, event) in &events {
            let id = detached_event_id(event).expect("workspace id");
            assert!(
                ids.insert(id),
                "{name} collided on a deterministic event id"
            );
            registry
                .enqueue_detached(&outbox, event, 60)
                .await
                .expect("enqueue distinct workspace update");
        }
        assert_eq!(run_hook_effect_count(&storage).await, 6);

        // Retrying one already completed event stays idempotent.
        sqlx::query("UPDATE outbox_effects SET status = 'done' WHERE effect_type = 'run_hook'")
            .execute(storage.write_pool())
            .await
            .expect("mark done");
        registry
            .enqueue_detached(&outbox, &base_event, 61)
            .await
            .expect("retry completed workspace update");
        assert_eq!(run_hook_effect_count(&storage).await, 6);
    }

    #[tokio::test]
    async fn detached_derivation_serializes_with_an_uncommitted_tracker_view() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let registry = HookRegistry::new(
            vec![spec_with(
                "task-started",
                "background_task.started",
                HookCondition::default(),
            )],
            None,
            dir.path().to_path_buf(),
        );
        let first = ServerEvent::BackgroundTaskUpdated {
            task: background_task("task1", BackgroundTaskStatus::Running),
        };
        let duplicate = ServerEvent::BackgroundTaskUpdated {
            task: background_task("task1", BackgroundTaskStatus::Running),
        };
        let second = ServerEvent::BackgroundTaskUpdated {
            task: background_task("task2", BackgroundTaskStatus::Running),
        };

        // Emulate a slow actor transaction that already derived task1's start but has not
        // committed its tracker view yet.
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut actor_view = registry.begin_tracker_view().await;
        let actor_derived = registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut actor_view,
                "t1",
                1,
                &first,
                10,
            )
            .await
            .expect("derive actor start");
        assert_eq!(actor_derived.len(), 1);
        assert_eq!(actor_derived[0].event, HookEventKind::BackgroundTaskStarted);

        // External observer events arrive while the actor transaction is still open. They must
        // wait for the actor's committed view instead of deriving duplicate/lost transitions.
        let external = tokio::spawn({
            let registry = registry.clone();
            let outbox = outbox.clone();
            async move {
                registry.enqueue_detached(&outbox, &duplicate, 11).await?;
                registry.enqueue_detached(&outbox, &second, 12).await
            }
        });
        tokio::task::yield_now().await;
        assert!(
            !external.is_finished(),
            "a detached derivation must not commit while another tracker view is open"
        );

        transaction
            .commit()
            .await
            .expect("commit actor transaction");
        registry.commit_tracker_view(actor_view);
        external
            .await
            .expect("external task")
            .expect("external enqueue");

        // Actor task1 start plus external task2 start; the duplicate task1 start was suppressed.
        assert_eq!(run_hook_effect_count(&storage).await, 2);
        // Both the actor's and the external observer's state survive the commit.
        let later_duplicate = registry.derive_events(
            "check:1",
            &ServerEvent::BackgroundTaskUpdated {
                task: background_task("task1", BackgroundTaskStatus::Running),
            },
            20,
        );
        assert!(
            later_duplicate.is_empty(),
            "the actor's committed tracker state must not be overwritten"
        );
        let later_second = registry.derive_events(
            "check:2",
            &ServerEvent::BackgroundTaskUpdated {
                task: background_task("task2", BackgroundTaskStatus::Running),
            },
            21,
        );
        assert!(
            later_second.is_empty(),
            "a detached derivation must not be lost behind an older actor view"
        );
    }

    #[tokio::test]
    async fn tracker_rollback_keeps_transitions_derivable() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let registry = HookRegistry::new(Vec::new(), None, dir.path().to_path_buf());

        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut tracker = registry.begin_tracker_view().await;
        let working = registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut tracker,
                "t1",
                1,
                &ServerEvent::ThreadUpdated {
                    thread: thread("t1", ThreadStatus::Working),
                },
                10,
            )
            .await
            .expect("derive working");
        assert!(
            working
                .iter()
                .any(|event| event.event == HookEventKind::ThreadStatusChanged)
        );
        transaction.commit().await.expect("commit");
        registry.commit_tracker_view(tracker);

        let idle = ServerEvent::ThreadUpdated {
            thread: thread("t1", ThreadStatus::Idle),
        };
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut tracker = registry.begin_tracker_view().await;
        let rolled_back = registry
            .enqueue_in_tx(&mut transaction, &outbox, &mut tracker, "t1", 2, &idle, 20)
            .await
            .expect("derive idle");
        assert!(
            rolled_back
                .iter()
                .any(|event| event.event == HookEventKind::ThreadIdle)
        );
        transaction.rollback().await.expect("rollback");
        drop(tracker);

        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut retry_tracker = registry.begin_tracker_view().await;
        let retried = registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut retry_tracker,
                "t1",
                2,
                &idle,
                21,
            )
            .await
            .expect("retry idle");
        transaction.commit().await.expect("commit retry");
        registry.commit_tracker_view(retry_tracker);
        assert!(
            retried
                .iter()
                .any(|event| event.event == HookEventKind::ThreadIdle),
            "a rolled-back transaction must not suppress the retried transition"
        );
        assert_eq!(run_hook_effect_count(&storage).await, 0);
    }

    fn background_task(task_id: &str, status: BackgroundTaskStatus) -> BackgroundTaskSummary {
        BackgroundTaskSummary {
            task_id: task_id.to_owned(),
            thread_id: "t1".to_owned(),
            turn_id: "turn1".to_owned(),
            status,
            title: "Background task".to_owned(),
            ..BackgroundTaskSummary::default()
        }
    }

    fn browser_approval(status: BrowserApprovalStatus) -> BrowserApproval {
        BrowserApproval {
            approval_id: "ba1".to_owned(),
            session_id: "bs1".to_owned(),
            thread_id: Some("t1".to_owned()),
            turn_id: Some("turn1".to_owned()),
            action_kind: BrowserApprovalActionKind::UploadFile,
            target_origin: "https://example.test".to_owned(),
            status,
            ..BrowserApproval::default()
        }
    }

    fn workspace(status: WorkspaceStatus) -> Workspace {
        Workspace {
            workspace_id: "ws1".to_owned(),
            status,
            ..Workspace::default()
        }
    }

    #[test]
    fn maps_low_frequency_lifecycle_events() {
        let registry = registry();

        let renamed = registry.derive_events(
            "t1:1",
            &ServerEvent::ThreadRenamed {
                thread: thread("t1", ThreadStatus::Idle),
            },
            10,
        );
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].event, HookEventKind::ThreadRenamed);
        assert_eq!(renamed[0].thread_id.as_deref(), Some("t1"));

        let deleted = registry.derive_events(
            "p:1",
            &ServerEvent::ProjectDeleted {
                project_id: "p1".to_owned(),
            },
            10,
        );
        assert_eq!(deleted[0].event, HookEventKind::ProjectDeleted);
        assert!(deleted[0].thread_id.is_none());
        assert_eq!(deleted[0].data["project_id"], "p1");

        let updated = registry.derive_events(
            "w:1",
            &ServerEvent::WorkspaceUpdated {
                workspace: workspace(WorkspaceStatus::Active),
            },
            10,
        );
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].event, HookEventKind::WorkspaceUpdated);
        assert_eq!(updated[0].data["to"], "active");
        let repeated = registry.derive_events(
            "w:2",
            &ServerEvent::WorkspaceUpdated {
                workspace: workspace(WorkspaceStatus::Active),
            },
            20,
        );
        assert_eq!(repeated.len(), 1);
        assert_eq!(repeated[0].event, HookEventKind::WorkspaceUpdated);
        assert_eq!(repeated[0].data["from"], "active");
        assert_eq!(repeated[0].data["to"], "active");
        let mut renamed_branch = workspace(WorkspaceStatus::Active);
        renamed_branch.branch_name = "feature/renamed".to_owned();
        let branch_update = registry.derive_events(
            "w:3",
            &ServerEvent::WorkspaceUpdated {
                workspace: renamed_branch,
            },
            25,
        );
        assert_eq!(branch_update.len(), 1);
        assert_eq!(
            branch_update[0].data["workspace"]["branch_name"],
            "feature/renamed"
        );
        let changed = registry.derive_events(
            "w:4",
            &ServerEvent::WorkspaceUpdated {
                workspace: workspace(WorkspaceStatus::Cleaned),
            },
            30,
        );
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].data["from"], "active");
        assert_eq!(changed[0].data["to"], "cleaned");

        let checkpoint = CheckpointRecord {
            checkpoint_id: "cp1".to_owned(),
            thread_id: "t1".to_owned(),
            turn_id: "turn1".to_owned(),
            ..CheckpointRecord::default()
        };
        let created = registry.derive_events(
            "t1:4",
            &ServerEvent::CheckpointCreated {
                checkpoint: checkpoint.clone(),
            },
            40,
        );
        assert_eq!(created[0].event, HookEventKind::CheckpointCreated);
        assert_eq!(created[0].thread_id.as_deref(), Some("t1"));
        assert_eq!(created[0].turn_id.as_deref(), Some("turn1"));

        let restored = registry.derive_events(
            "t1:5",
            &ServerEvent::CheckpointRestored {
                thread_id: "t1".to_owned(),
                restore_mode: RestoreMode::FilesAndConversation,
                rolled_back_turn_ids: vec!["turn2".to_owned()],
                restored_turn_ids: vec!["turn1".to_owned()],
            },
            50,
        );
        assert_eq!(restored[0].event, HookEventKind::CheckpointRestored);
        assert_eq!(restored[0].data["restore_mode"], "files_and_conversation");
        assert_eq!(restored[0].data["rolled_back_turn_ids"][0], "turn2");

        let pull_requests = registry.derive_events(
            "t1:6",
            &ServerEvent::PullRequestsUpdated {
                thread_id: "t1".to_owned(),
                pull_requests: Vec::new(),
            },
            60,
        );
        assert_eq!(pull_requests[0].event, HookEventKind::PullRequestsUpdated);
        assert_eq!(pull_requests[0].thread_id.as_deref(), Some("t1"));

        let queue = registry.derive_events(
            "t1:7",
            &ServerEvent::QueueChanged {
                thread_id: "t1".to_owned(),
                queue_held: true,
                queued_turn_ids: vec!["turn2".to_owned()],
            },
            70,
        );
        assert_eq!(queue[0].event, HookEventKind::QueueChanged);
        assert_eq!(queue[0].data["queue_held"], true);
        assert_eq!(queue[0].data["queued_turn_ids"][0], "turn2");

        let run = SubagentRun {
            subagent_id: "sub1".to_owned(),
            thread_id: "t1".to_owned(),
            parent_turn_id: Some("turn1".to_owned()),
            status: SubagentStatus::Running,
            ..SubagentRun::default()
        };
        let subagent_started = registry.derive_events(
            "t1:8",
            &ServerEvent::SubagentStarted { run: run.clone() },
            80,
        );
        assert_eq!(subagent_started[0].event, HookEventKind::SubagentStarted);
        assert_eq!(subagent_started[0].turn_id.as_deref(), Some("turn1"));
        assert_eq!(subagent_started[0].data["run"]["subagent_id"], "sub1");

        let mut completed = run;
        completed.status = SubagentStatus::Completed;
        let subagent_completed = registry.derive_events(
            "t1:9",
            &ServerEvent::SubagentCompleted {
                thread_id: "t1".to_owned(),
                run: completed,
            },
            90,
        );
        assert_eq!(
            subagent_completed[0].event,
            HookEventKind::SubagentCompleted
        );
        assert_eq!(subagent_completed[0].data["status"], "completed");

        let blocked = registry.derive_events(
            "t1:10",
            &ServerEvent::AgentTeamGuardrailBlocked {
                worker_id: "run1".to_owned(),
                reason: "read_only".to_owned(),
                detail: "blocked a write tool call".to_owned(),
            },
            100,
        );
        assert_eq!(blocked[0].event, HookEventKind::AgentTeamGuardrailBlocked);
        assert_eq!(blocked[0].data["worker_id"], "run1");
        assert_eq!(blocked[0].data["reason"], "read_only");
        assert_eq!(blocked[0].data["detail"], "blocked a write tool call");
    }

    #[test]
    fn background_task_updates_emit_started_and_finished_once() {
        let registry = registry();
        let running = background_task("task1", BackgroundTaskStatus::Running);
        let started = registry.derive_events(
            "t1:1",
            &ServerEvent::BackgroundTaskUpdated {
                task: running.clone(),
            },
            10,
        );
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].event, HookEventKind::BackgroundTaskStarted);
        assert_eq!(started[0].thread_id.as_deref(), Some("t1"));
        assert_eq!(started[0].turn_id.as_deref(), Some("turn1"));
        assert_eq!(started[0].data["task"]["status"], "running");

        let mut progress = running;
        progress.updated_at = 20;
        let repeated = registry.derive_events(
            "t1:2",
            &ServerEvent::BackgroundTaskUpdated { task: progress },
            20,
        );
        assert!(
            repeated.is_empty(),
            "repeated running progress must not re-emit background_task.started"
        );

        let mut completed = background_task("task1", BackgroundTaskStatus::Completed);
        completed.exit_code = Some(0);
        let finished = registry.derive_events(
            "t1:3",
            &ServerEvent::BackgroundTaskUpdated {
                task: completed.clone(),
            },
            30,
        );
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].event, HookEventKind::BackgroundTaskFinished);
        assert_eq!(finished[0].data["status"], "completed");
        assert_eq!(finished[0].data["exit_code"], 0);
        assert_eq!(finished[0].data["task"]["task_id"], "task1");

        let duplicate = registry.derive_events(
            "t1:4",
            &ServerEvent::BackgroundTaskUpdated { task: completed },
            40,
        );
        assert!(
            duplicate.is_empty(),
            "repeated terminal updates must not re-emit background_task.finished"
        );

        let failed_first = registry.derive_events(
            "t1:5",
            &ServerEvent::BackgroundTaskUpdated {
                task: background_task("task2", BackgroundTaskStatus::Failed),
            },
            50,
        );
        assert_eq!(failed_first.len(), 1);
        assert_eq!(failed_first[0].event, HookEventKind::BackgroundTaskFinished);
        assert_eq!(failed_first[0].data["status"], "failed");

        let cancelled_first = registry.derive_events(
            "t1:6",
            &ServerEvent::BackgroundTaskUpdated {
                task: background_task("task3", BackgroundTaskStatus::Cancelled),
            },
            60,
        );
        assert_eq!(
            cancelled_first
                .iter()
                .map(|event| event.event)
                .collect::<Vec<_>>(),
            vec![HookEventKind::BackgroundTaskFinished]
        );
        assert_eq!(cancelled_first[0].data["status"], "cancelled");
    }

    #[test]
    fn maps_browser_approvals_and_opened_sessions() {
        let registry = registry();
        let waiting = registry.derive_events(
            "b:1",
            &ServerEvent::BrowserApprovalRequested {
                approval: browser_approval(BrowserApprovalStatus::Pending),
            },
            10,
        );
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].event, HookEventKind::BrowserApprovalWaiting);
        assert_eq!(waiting[0].thread_id.as_deref(), Some("t1"));
        assert_eq!(waiting[0].turn_id.as_deref(), Some("turn1"));
        assert_eq!(waiting[0].data["approval_id"], "ba1");
        assert_eq!(waiting[0].data["status"], "pending");

        let resolved = registry.derive_events(
            "b:2",
            &ServerEvent::BrowserApprovalResolved {
                approval: browser_approval(BrowserApprovalStatus::Approved),
            },
            20,
        );
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].event, HookEventKind::BrowserApprovalResolved);
        assert_eq!(resolved[0].data["status"], "approved");
        assert_eq!(resolved[0].data["approval"]["approval_id"], "ba1");

        let opened = registry.derive_events(
            "b:3",
            &ServerEvent::BrowserSessionOpenedByAgent {
                session: braid_protocol::browser::BrowserSession {
                    session_id: "bs1".to_owned(),
                    thread_id: Some("t1".to_owned()),
                    ..Default::default()
                },
                project_id: Some("p1".to_owned()),
            },
            30,
        );
        assert_eq!(opened.len(), 1);
        assert_eq!(opened[0].event, HookEventKind::BrowserSessionOpenedByAgent);
        assert_eq!(opened[0].thread_id.as_deref(), Some("t1"));
        assert_eq!(opened[0].data["project_id"], "p1");
        assert_eq!(opened[0].data["session"]["session_id"], "bs1");
    }

    #[test]
    fn excludes_streaming_and_progress_events() {
        let registry = registry();
        let events = vec![
            ServerEvent::TextDelta {
                thread_id: "t1".to_owned(),
                turn_id: "turn1".to_owned(),
                delta_seq: 1,
                text: "token".to_owned(),
                segment_id: None,
            },
            ServerEvent::ReasoningDelta {
                thread_id: "t1".to_owned(),
                turn_id: "turn1".to_owned(),
                delta_seq: 1,
                text: "thinking".to_owned(),
                segment_id: None,
            },
            ServerEvent::TurnHotSnapshot {
                thread_id: "t1".to_owned(),
                snapshot: TurnHotSnapshot::default(),
            },
            ServerEvent::ToolProgress {
                thread_id: "t1".to_owned(),
                turn_id: "turn1".to_owned(),
                progress: ToolCallProgress::default(),
            },
            ServerEvent::SubagentDelta {
                thread_id: "t1".to_owned(),
                subagent_id: "sub1".to_owned(),
                item: SubagentItem {
                    kind: SubagentItemKind::Reasoning,
                    ..SubagentItem::default()
                },
            },
            ServerEvent::BrowserAgentCursor {
                session_id: "bs1".to_owned(),
                x: 1.0,
                y: 2.0,
                action_kind: None,
                label: None,
                timestamp_ms: 1,
            },
            ServerEvent::BrowserSubagentStepRecorded {
                run_id: "run1".to_owned(),
                step: BrowserSubagentStep::default(),
            },
            ServerEvent::BrowserRuntimeDownloadProgress {
                progress: BrowserDownloadProgress::default(),
            },
            ServerEvent::BrowserDownloadUpdated {
                download: BrowserDownload::default(),
            },
            ServerEvent::Unknown,
        ];
        for event in events {
            let derived = registry.derive_events("t1:1", &event, 10);
            assert!(
                derived.is_empty(),
                "streaming or progress event must not derive a hook event: {event:?}"
            );
        }
    }

    #[test]
    fn every_kind_has_a_unique_name_and_sample_payload() {
        let mut names = HashSet::new();
        for kind in HookEventKind::ALL {
            assert!(
                names.insert(kind.as_str()),
                "duplicate event name {}",
                kind.as_str()
            );
            let event = sample_event(kind, Some("host-test".to_owned()));
            assert_eq!(event.event, kind);
            assert_eq!(
                serde_json::to_value(&event).expect("serializes")["event"],
                kind.as_str()
            );
            assert!(
                event.data.as_object().is_some_and(|data| !data.is_empty()),
                "{} must have meaningful sample data",
                kind.as_str()
            );
        }
    }

    #[test]
    fn catalog_lists_every_event_once_with_source_and_description() {
        let mut names = HashSet::new();
        assert_eq!(EVENT_CATALOG.len(), HookEventKind::ALL.len());
        for entry in EVENT_CATALOG {
            assert!(
                names.insert(entry.kind.as_str()),
                "duplicate catalog event {}",
                entry.kind.as_str()
            );
            assert!(!entry.description.is_empty());
            assert!(
                matches!(entry.source, "committed" | "detached" | "direct"),
                "unexpected source {} for {}",
                entry.source,
                entry.kind.as_str()
            );
        }
        for kind in HookEventKind::ALL {
            assert!(
                names.contains(kind.as_str()),
                "catalog misses {}",
                kind.as_str()
            );
        }
    }

    fn sample_keys(value: &Value) -> Vec<String> {
        let mut keys: Vec<String> = value
            .as_object()
            .expect("sample object")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    }

    fn parse_sample<T: serde::de::DeserializeOwned>(value: &Value) -> T {
        serde_json::from_value(value.clone()).unwrap_or_else(|error| {
            panic!("sample value does not deserialize as the protocol type: {error}")
        })
    }

    fn derive_one(registry: &HookRegistry, event: &ServerEvent, kind: HookEventKind) -> HookEvent {
        registry
            .derive_events("test:0", event, 10)
            .into_iter()
            .find(|derived| derived.event == kind)
            .unwrap_or_else(|| panic!("derive did not emit {}", kind.as_str()))
    }

    fn assert_sample_matches(kind: HookEventKind, derived: &HookEvent) {
        let sample = sample_event(kind, Some("host-test".to_owned()));
        assert_eq!(sample.event, derived.event, "event kind {}", kind.as_str());
        assert_eq!(sample.hook_version, derived.hook_version);
        assert_eq!(
            sample.thread_id,
            derived.thread_id,
            "{} envelope thread_id",
            kind.as_str()
        );
        assert_eq!(
            sample.turn_id,
            derived.turn_id,
            "{} envelope turn_id",
            kind.as_str()
        );
        assert_eq!(
            sample.data,
            derived.data,
            "{} sample payload must match the real derive payload",
            kind.as_str()
        );
    }

    fn check_sample(
        covered: &mut HashSet<HookEventKind>,
        kind: HookEventKind,
        derived: &HookEvent,
    ) {
        covered.insert(kind);
        assert_sample_matches(kind, derived);
    }

    #[test]
    fn sample_payloads_match_derived_shapes() {
        let mut covered = HashSet::new();

        // thread.started / thread.idle / thread.status_changed / thread.archived
        let started_sample = sample_event(HookEventKind::ThreadStarted, None);
        let idle_thread: Thread = parse_sample(&started_sample.data["thread"]);
        let reg = registry();
        let started = derive_one(
            &reg,
            &ServerEvent::ThreadCreated {
                thread: idle_thread.clone(),
            },
            HookEventKind::ThreadStarted,
        );
        check_sample(&mut covered, HookEventKind::ThreadStarted, &started);

        let changed_sample = sample_event(HookEventKind::ThreadStatusChanged, None);
        let changed_thread: Thread = parse_sample(&changed_sample.data["thread"]);
        let mut working_thread = changed_thread.clone();
        working_thread.status = ThreadStatus::Working;
        let reg = registry();
        reg.derive_events(
            "test:0",
            &ServerEvent::ThreadCreated {
                thread: working_thread,
            },
            10,
        );
        let transition = reg.derive_events(
            "test:0",
            &ServerEvent::ThreadUpdated {
                thread: changed_thread,
            },
            20,
        );
        let status_changed = transition
            .iter()
            .find(|event| event.event == HookEventKind::ThreadStatusChanged)
            .expect("thread.status_changed derived");
        check_sample(
            &mut covered,
            HookEventKind::ThreadStatusChanged,
            status_changed,
        );
        let idle = transition
            .iter()
            .find(|event| event.event == HookEventKind::ThreadIdle)
            .expect("thread.idle derived");
        check_sample(&mut covered, HookEventKind::ThreadIdle, idle);

        let archived_sample = sample_event(HookEventKind::ThreadArchived, None);
        let archived_thread: Thread = parse_sample(&archived_sample.data["thread"]);
        let mut unarchived = archived_thread.clone();
        unarchived.archived_at = None;
        let reg = registry();
        reg.derive_events(
            "test:0",
            &ServerEvent::ThreadCreated { thread: unarchived },
            10,
        );
        let archived = derive_one(
            &reg,
            &ServerEvent::ThreadUpdated {
                thread: archived_thread,
            },
            HookEventKind::ThreadArchived,
        );
        check_sample(&mut covered, HookEventKind::ThreadArchived, &archived);

        let deleted_sample = sample_event(HookEventKind::ThreadDeleted, None);
        let deleted_thread_id: String = parse_sample(&deleted_sample.data["thread_id"]);
        let reg = registry();
        let deleted = derive_one(
            &reg,
            &ServerEvent::ThreadDeleted {
                thread_id: deleted_thread_id,
            },
            HookEventKind::ThreadDeleted,
        );
        check_sample(&mut covered, HookEventKind::ThreadDeleted, &deleted);

        let renamed_sample = sample_event(HookEventKind::ThreadRenamed, None);
        let renamed_thread: Thread = parse_sample(&renamed_sample.data["thread"]);
        let reg = registry();
        let renamed = derive_one(
            &reg,
            &ServerEvent::ThreadRenamed {
                thread: renamed_thread,
            },
            HookEventKind::ThreadRenamed,
        );
        check_sample(&mut covered, HookEventKind::ThreadRenamed, &renamed);

        // prompt.submitted / turn.started / turn.ended
        let prompt_sample = sample_event(HookEventKind::PromptSubmitted, None);
        let queued_turn: Turn = parse_sample(&prompt_sample.data);
        let reg = registry();
        let prompt = derive_one(
            &reg,
            &ServerEvent::TurnQueued { turn: queued_turn },
            HookEventKind::PromptSubmitted,
        );
        check_sample(&mut covered, HookEventKind::PromptSubmitted, &prompt);

        let turn_started_sample = sample_event(HookEventKind::TurnStarted, None);
        let running_turn: Turn = parse_sample(&turn_started_sample.data);
        let reg = registry();
        let turn_started = derive_one(
            &reg,
            &ServerEvent::TurnStarted { turn: running_turn },
            HookEventKind::TurnStarted,
        );
        check_sample(&mut covered, HookEventKind::TurnStarted, &turn_started);

        let ended_sample = sample_event(HookEventKind::TurnEnded, None);
        let ended_turn: Turn = parse_sample(&ended_sample.data["turn"]);
        let reg = registry();
        let ended = derive_one(
            &reg,
            &ServerEvent::TurnCompleted { turn: ended_turn },
            HookEventKind::TurnEnded,
        );
        check_sample(&mut covered, HookEventKind::TurnEnded, &ended);

        // approval.waiting / question.waiting / approval.resolved / question.resolved
        let waiting_sample = sample_event(HookEventKind::ApprovalWaiting, None);
        let waiting_approval: Approval = parse_sample(&waiting_sample.data);
        let reg = registry();
        let waiting = derive_one(
            &reg,
            &ServerEvent::ApprovalRequested {
                approval: waiting_approval,
            },
            HookEventKind::ApprovalWaiting,
        );
        check_sample(&mut covered, HookEventKind::ApprovalWaiting, &waiting);

        let question_sample = sample_event(HookEventKind::QuestionWaiting, None);
        let question_approval: Approval = parse_sample(&question_sample.data);
        let reg = registry();
        let question_waiting = derive_one(
            &reg,
            &ServerEvent::ApprovalRequested {
                approval: question_approval,
            },
            HookEventKind::QuestionWaiting,
        );
        check_sample(
            &mut covered,
            HookEventKind::QuestionWaiting,
            &question_waiting,
        );

        let resolved_sample = sample_event(HookEventKind::ApprovalResolved, None);
        let resolved_approval: Approval = parse_sample(&resolved_sample.data["approval"]);
        let reg = registry();
        let resolved = derive_one(
            &reg,
            &ServerEvent::ApprovalResolved {
                approval: resolved_approval,
            },
            HookEventKind::ApprovalResolved,
        );
        check_sample(&mut covered, HookEventKind::ApprovalResolved, &resolved);

        let question_resolved_sample = sample_event(HookEventKind::QuestionResolved, None);
        let answered_approval: Approval = parse_sample(&question_resolved_sample.data["approval"]);
        let reg = registry();
        let question_resolved = derive_one(
            &reg,
            &ServerEvent::ApprovalResolved {
                approval: answered_approval,
            },
            HookEventKind::QuestionResolved,
        );
        check_sample(
            &mut covered,
            HookEventKind::QuestionResolved,
            &question_resolved,
        );

        // action_approval.waiting / action_approval.resolved
        let action_wait_sample = sample_event(HookEventKind::ActionApprovalWaiting, None);
        let action_wait_approval: ActionApproval =
            parse_sample(&action_wait_sample.data["approval"]);
        let action_wait_workspace: String = parse_sample(&action_wait_sample.data["workspace_id"]);
        let action_wait_pty: Option<String> =
            parse_sample(&action_wait_sample.data["pty_session_id"]);
        let reg = registry();
        let action_waiting = derive_one(
            &reg,
            &ServerEvent::ActionApprovalRequested {
                approval: action_wait_approval,
                workspace_id: action_wait_workspace,
                pty_session_id: action_wait_pty,
            },
            HookEventKind::ActionApprovalWaiting,
        );
        check_sample(
            &mut covered,
            HookEventKind::ActionApprovalWaiting,
            &action_waiting,
        );

        let action_resolved_sample = sample_event(HookEventKind::ActionApprovalResolved, None);
        let action_resolved_approval: ActionApproval =
            parse_sample(&action_resolved_sample.data["approval"]);
        let action_resolved_workspace: String =
            parse_sample(&action_resolved_sample.data["workspace_id"]);
        let action_resolved_pty: Option<String> =
            parse_sample(&action_resolved_sample.data["pty_session_id"]);
        let reg = registry();
        let action_resolved = derive_one(
            &reg,
            &ServerEvent::ActionApprovalResolved {
                approval: action_resolved_approval,
                workspace_id: action_resolved_workspace,
                pty_session_id: action_resolved_pty,
            },
            HookEventKind::ActionApprovalResolved,
        );
        check_sample(
            &mut covered,
            HookEventKind::ActionApprovalResolved,
            &action_resolved,
        );

        // auth.required
        let auth_sample = sample_event(HookEventKind::AuthRequired, None);
        let auth_provider: String = parse_sample(&auth_sample.data["provider"]);
        let auth_message: String = parse_sample(&auth_sample.data["message"]);
        let reg = registry();
        let auth = derive_one(
            &reg,
            &ServerEvent::AuthRequired {
                thread_id: "test-thread".to_owned(),
                provider: auth_provider,
                message: auth_message,
            },
            HookEventKind::AuthRequired,
        );
        check_sample(&mut covered, HookEventKind::AuthRequired, &auth);

        // changes.committed / changes.pushed are detached events with plain string fields.
        let committed = sample_event(HookEventKind::ChangesCommitted, None);
        covered.insert(HookEventKind::ChangesCommitted);
        assert_eq!(committed.thread_id.as_deref(), Some("test-thread"));
        assert!(committed.turn_id.is_none());
        assert_eq!(
            sample_keys(&committed.data),
            vec!["branch", "head", "subject", "workspace_id"]
        );
        assert_eq!(committed.data["workspace_id"], "test-workspace");
        assert_eq!(committed.data["branch"], "braid/test-thread");
        assert_eq!(committed.data["head"], "abc123");
        assert_eq!(committed.data["subject"], "Test commit");

        let pushed = sample_event(HookEventKind::ChangesPushed, None);
        covered.insert(HookEventKind::ChangesPushed);
        assert_eq!(pushed.thread_id.as_deref(), Some("test-thread"));
        assert!(pushed.turn_id.is_none());
        assert_eq!(
            sample_keys(&pushed.data),
            vec!["branch", "head", "workspace_id"]
        );
        assert_eq!(pushed.data["workspace_id"], "test-workspace");
        assert_eq!(pushed.data["branch"], "braid/test-thread");
        assert_eq!(pushed.data["head"], "abc123");

        // project.deleted / workspace.updated
        let project_sample = sample_event(HookEventKind::ProjectDeleted, None);
        let project_id: String = parse_sample(&project_sample.data["project_id"]);
        let reg = registry();
        let project = derive_one(
            &reg,
            &ServerEvent::ProjectDeleted { project_id },
            HookEventKind::ProjectDeleted,
        );
        check_sample(&mut covered, HookEventKind::ProjectDeleted, &project);

        let workspace_sample = sample_event(HookEventKind::WorkspaceUpdated, None);
        let cleaned_workspace: Workspace = parse_sample(&workspace_sample.data["workspace"]);
        let mut active_workspace = cleaned_workspace.clone();
        active_workspace.status = WorkspaceStatus::Active;
        let reg = registry();
        reg.derive_events(
            "test:0",
            &ServerEvent::WorkspaceUpdated {
                workspace: active_workspace,
            },
            10,
        );
        let workspace_updated = derive_one(
            &reg,
            &ServerEvent::WorkspaceUpdated {
                workspace: cleaned_workspace,
            },
            HookEventKind::WorkspaceUpdated,
        );
        check_sample(
            &mut covered,
            HookEventKind::WorkspaceUpdated,
            &workspace_updated,
        );

        // checkpoint.created / checkpoint.restored
        let checkpoint_sample = sample_event(HookEventKind::CheckpointCreated, None);
        let checkpoint: CheckpointRecord = parse_sample(&checkpoint_sample.data["checkpoint"]);
        let reg = registry();
        let checkpoint_created = derive_one(
            &reg,
            &ServerEvent::CheckpointCreated { checkpoint },
            HookEventKind::CheckpointCreated,
        );
        check_sample(
            &mut covered,
            HookEventKind::CheckpointCreated,
            &checkpoint_created,
        );

        let restored_sample = sample_event(HookEventKind::CheckpointRestored, None);
        let restore_mode: RestoreMode = parse_sample(&restored_sample.data["restore_mode"]);
        let rolled_back_turn_ids: Vec<String> =
            parse_sample(&restored_sample.data["rolled_back_turn_ids"]);
        let restored_turn_ids: Vec<String> =
            parse_sample(&restored_sample.data["restored_turn_ids"]);
        let reg = registry();
        let checkpoint_restored = derive_one(
            &reg,
            &ServerEvent::CheckpointRestored {
                thread_id: "test-thread".to_owned(),
                restore_mode,
                rolled_back_turn_ids,
                restored_turn_ids,
            },
            HookEventKind::CheckpointRestored,
        );
        check_sample(
            &mut covered,
            HookEventKind::CheckpointRestored,
            &checkpoint_restored,
        );

        // pull_requests.updated / queue.changed
        let pull_requests_sample = sample_event(HookEventKind::PullRequestsUpdated, None);
        let pull_requests: Vec<PullRequestRecord> =
            parse_sample(&pull_requests_sample.data["pull_requests"]);
        let reg = registry();
        let pull_requests_updated = derive_one(
            &reg,
            &ServerEvent::PullRequestsUpdated {
                thread_id: "test-thread".to_owned(),
                pull_requests,
            },
            HookEventKind::PullRequestsUpdated,
        );
        check_sample(
            &mut covered,
            HookEventKind::PullRequestsUpdated,
            &pull_requests_updated,
        );

        let queue_sample = sample_event(HookEventKind::QueueChanged, None);
        let queue_held: bool = parse_sample(&queue_sample.data["queue_held"]);
        let queued_turn_ids: Vec<String> = parse_sample(&queue_sample.data["queued_turn_ids"]);
        let reg = registry();
        let queue_changed = derive_one(
            &reg,
            &ServerEvent::QueueChanged {
                thread_id: "test-thread".to_owned(),
                queue_held,
                queued_turn_ids,
            },
            HookEventKind::QueueChanged,
        );
        check_sample(&mut covered, HookEventKind::QueueChanged, &queue_changed);

        // subagent.started / subagent.completed
        let subagent_started_sample = sample_event(HookEventKind::SubagentStarted, None);
        let running_subagent: SubagentRun = parse_sample(&subagent_started_sample.data["run"]);
        let reg = registry();
        let subagent_started = derive_one(
            &reg,
            &ServerEvent::SubagentStarted {
                run: running_subagent,
            },
            HookEventKind::SubagentStarted,
        );
        check_sample(
            &mut covered,
            HookEventKind::SubagentStarted,
            &subagent_started,
        );

        let subagent_completed_sample = sample_event(HookEventKind::SubagentCompleted, None);
        let completed_subagent: SubagentRun = parse_sample(&subagent_completed_sample.data["run"]);
        let reg = registry();
        let subagent_completed = derive_one(
            &reg,
            &ServerEvent::SubagentCompleted {
                thread_id: "test-thread".to_owned(),
                run: completed_subagent,
            },
            HookEventKind::SubagentCompleted,
        );
        check_sample(
            &mut covered,
            HookEventKind::SubagentCompleted,
            &subagent_completed,
        );

        // providers.updated / remote_hosts.updated
        let providers_sample = sample_event(HookEventKind::ProvidersUpdated, None);
        let providers: Vec<ProviderSummary> = parse_sample(&providers_sample.data["providers"]);
        let reg = registry();
        let providers_updated = derive_one(
            &reg,
            &ServerEvent::ProvidersUpdated { providers },
            HookEventKind::ProvidersUpdated,
        );
        check_sample(
            &mut covered,
            HookEventKind::ProvidersUpdated,
            &providers_updated,
        );

        let hosts_sample = sample_event(HookEventKind::RemoteHostsUpdated, None);
        let hosts: Vec<RemoteHostSummary> = parse_sample(&hosts_sample.data["hosts"]);
        let reg = registry();
        let hosts_updated = derive_one(
            &reg,
            &ServerEvent::RemoteHostsUpdated { hosts },
            HookEventKind::RemoteHostsUpdated,
        );
        check_sample(
            &mut covered,
            HookEventKind::RemoteHostsUpdated,
            &hosts_updated,
        );

        // browser.session_opened_by_agent
        let browser_session_sample = sample_event(HookEventKind::BrowserSessionOpenedByAgent, None);
        let session: BrowserSession = parse_sample(&browser_session_sample.data["session"]);
        let browser_project_id: Option<String> =
            parse_sample(&browser_session_sample.data["project_id"]);
        let reg = registry();
        let browser_opened = derive_one(
            &reg,
            &ServerEvent::BrowserSessionOpenedByAgent {
                session,
                project_id: browser_project_id,
            },
            HookEventKind::BrowserSessionOpenedByAgent,
        );
        check_sample(
            &mut covered,
            HookEventKind::BrowserSessionOpenedByAgent,
            &browser_opened,
        );

        // background_task.started / background_task.finished
        let task_started_sample = sample_event(HookEventKind::BackgroundTaskStarted, None);
        let running_task: BackgroundTaskSummary = parse_sample(&task_started_sample.data["task"]);
        let reg = registry();
        let task_started = derive_one(
            &reg,
            &ServerEvent::BackgroundTaskUpdated { task: running_task },
            HookEventKind::BackgroundTaskStarted,
        );
        check_sample(
            &mut covered,
            HookEventKind::BackgroundTaskStarted,
            &task_started,
        );

        let task_finished_sample = sample_event(HookEventKind::BackgroundTaskFinished, None);
        let finished_task: BackgroundTaskSummary = parse_sample(&task_finished_sample.data["task"]);
        let reg = registry();
        let task_finished = derive_one(
            &reg,
            &ServerEvent::BackgroundTaskUpdated {
                task: finished_task,
            },
            HookEventKind::BackgroundTaskFinished,
        );
        check_sample(
            &mut covered,
            HookEventKind::BackgroundTaskFinished,
            &task_finished,
        );

        // browser_approval.waiting / browser_approval.resolved
        let browser_wait_sample = sample_event(HookEventKind::BrowserApprovalWaiting, None);
        let browser_wait_approval: BrowserApproval = parse_sample(&browser_wait_sample.data);
        let reg = registry();
        let browser_waiting = derive_one(
            &reg,
            &ServerEvent::BrowserApprovalRequested {
                approval: browser_wait_approval,
            },
            HookEventKind::BrowserApprovalWaiting,
        );
        check_sample(
            &mut covered,
            HookEventKind::BrowserApprovalWaiting,
            &browser_waiting,
        );

        let browser_resolved_sample = sample_event(HookEventKind::BrowserApprovalResolved, None);
        let browser_resolved_approval: BrowserApproval =
            parse_sample(&browser_resolved_sample.data["approval"]);
        let reg = registry();
        let browser_resolved = derive_one(
            &reg,
            &ServerEvent::BrowserApprovalResolved {
                approval: browser_resolved_approval,
            },
            HookEventKind::BrowserApprovalResolved,
        );
        check_sample(
            &mut covered,
            HookEventKind::BrowserApprovalResolved,
            &browser_resolved,
        );

        // agent_team.guardrail_blocked
        let agent_team_sample = sample_event(HookEventKind::AgentTeamGuardrailBlocked, None);
        let worker_id: String = parse_sample(&agent_team_sample.data["worker_id"]);
        let reason: String = parse_sample(&agent_team_sample.data["reason"]);
        let detail: String = parse_sample(&agent_team_sample.data["detail"]);
        let reg = registry();
        let blocked = derive_one(
            &reg,
            &ServerEvent::AgentTeamGuardrailBlocked {
                worker_id,
                reason,
                detail,
            },
            HookEventKind::AgentTeamGuardrailBlocked,
        );
        check_sample(
            &mut covered,
            HookEventKind::AgentTeamGuardrailBlocked,
            &blocked,
        );

        for kind in HookEventKind::ALL {
            assert!(
                covered.contains(&kind),
                "sample shape test misses {}",
                kind.as_str()
            );
        }
        assert_eq!(covered.len(), HookEventKind::ALL.len());
    }

    fn spec_with(id: &str, pattern: &str, when: HookCondition) -> HookSpec {
        HookSpec {
            id: id.to_owned(),
            event: HookEventPattern::parse(pattern).expect("event pattern"),
            when,
            command: "/usr/bin/true".to_owned(),
            args: Vec::new(),
            cwd: HookCwd::Host,
            timeout: Duration::from_secs(5),
            env: BTreeMap::new(),
            enabled: true,
        }
    }

    fn hook_event(kind: HookEventKind, thread_id: Option<&str>, data: Value) -> HookEvent {
        HookEvent {
            hook_version: HOOK_VERSION.to_owned(),
            event: kind,
            event_id: "test:1".to_owned(),
            occurred_at: 10,
            host_id: None,
            thread_id: thread_id.map(str::to_owned),
            turn_id: None,
            data,
        }
    }

    #[test]
    fn parses_when_filter_and_wildcard_event_selectors() {
        let doc = r#"
[[hooks]]
id = "turn-failed-codex"
event = "turn.*"
command = "/usr/bin/true"
when = { outcome = "failed", status = "failed", provider = "codex", workspace_id = "ws-1", workspace_id_contains = "ws-", thread_id = "t1", origin = "user" }

[[hooks]]
id = "approval-alias"
event = "approval.*"
command = "/usr/bin/true"
filter = { status = "pending" }
"#;
        let specs = parse_hooks(doc, Path::new("hooks.toml")).expect("valid wildcard hooks");
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].event.as_str(), "turn.*");
        assert!(specs[0].event.matches(HookEventKind::TurnStarted));
        assert!(specs[0].event.matches(HookEventKind::TurnEnded));
        assert!(!specs[0].event.matches(HookEventKind::ApprovalWaiting));
        assert_eq!(
            specs[0].when,
            HookCondition {
                outcome: Some("failed".to_owned()),
                status: Some("failed".to_owned()),
                provider: Some("codex".to_owned()),
                workspace_id: Some("ws-1".to_owned()),
                workspace_id_contains: Some("ws-".to_owned()),
                thread_id: Some("t1".to_owned()),
                origin: Some("user".to_owned()),
            }
        );
        assert_eq!(specs[1].event.as_str(), "approval.*");
        assert!(specs[1].event.matches(HookEventKind::ApprovalWaiting));
        assert!(specs[1].event.matches(HookEventKind::ApprovalResolved));
        assert!(!specs[1].event.matches(HookEventKind::QuestionWaiting));
        assert_eq!(specs[1].when.status.as_deref(), Some("pending"));
        assert!(specs[1].when.outcome.is_none());

        for pattern in ["approval.*", "turn.*", "background_task.*", "changes.*"] {
            let single = format!(
                "[[hooks]]\nid = \"wild\"\nevent = \"{pattern}\"\ncommand = \"/usr/bin/true\"\n"
            );
            let spec = parse_hooks(&single, Path::new("hooks.toml")).expect("wildcard parses");
            assert_eq!(spec[0].event.as_str(), pattern);
        }
    }

    #[test]
    fn rejects_invalid_when_and_wildcard_documents() {
        let cases = [
            ("unknown when key", "when = { foo = \"bar\" }"),
            ("empty when value", "when = { status = \"\" }"),
            ("whitespace when value", "when = { provider = \"   \" }"),
            ("non-string when value", "when = { outcome = 1 }"),
            ("unknown hook field", "priority = 3"),
        ];
        for (name, extra) in cases {
            let doc = format!(
                "[[hooks]]\nid = \"bad\"\nevent = \"turn.ended\"\ncommand = \"/usr/bin/true\"\n{extra}\n"
            );
            assert!(
                parse_hooks(&doc, Path::new("hooks.toml")).is_err(),
                "{name} must be rejected"
            );
        }
        let both = r#"
[[hooks]]
id = "bad"
event = "turn.ended"
command = "/usr/bin/true"
when = { status = "completed" }
filter = { status = "failed" }
"#;
        assert!(
            parse_hooks(both, Path::new("hooks.toml")).is_err(),
            "when and filter together must be rejected"
        );
        for event in [
            "turn.finish",
            "tool.completed",
            "*",
            "approval.*.*",
            "turn.e*",
            "unknown.*",
            "turn.",
            "*.waiting",
        ] {
            let doc = format!(
                "[[hooks]]\nid = \"bad\"\nevent = \"{event}\"\ncommand = \"/usr/bin/true\"\n"
            );
            assert!(
                parse_hooks(&doc, Path::new("hooks.toml")).is_err(),
                "event selector `{event}` must be rejected"
            );
        }
        let unknown = parse_hooks(
            "[[hooks]]\nid = \"bad\"\nevent = \"turn.finish\"\ncommand = \"/usr/bin/true\"\n",
            Path::new("hooks.toml"),
        )
        .expect_err("unknown event")
        .to_string();
        assert!(
            unknown.contains("unknown hook event `turn.finish`"),
            "unexpected error: {unknown}"
        );
    }

    #[test]
    fn matches_exact_and_wildcard_patterns_with_conditions() {
        let pending = hook_event(
            HookEventKind::ApprovalWaiting,
            Some("t1"),
            json!({ "status": "pending" }),
        );
        let approved = hook_event(
            HookEventKind::ApprovalResolved,
            Some("t1"),
            json!({ "status": "approved" }),
        );
        let exact_pending = spec_with(
            "exact",
            "approval.waiting",
            HookCondition {
                status: Some("pending".to_owned()),
                ..HookCondition::default()
            },
        );
        assert!(exact_pending.matches(&pending));
        assert!(!exact_pending.matches(&approved));

        let approval_any = spec_with("approval-any", "approval.*", HookCondition::default());
        assert!(approval_any.matches(&pending));
        assert!(approval_any.matches(&approved));
        assert!(!approval_any.matches(&sample_event(HookEventKind::TurnEnded, None)));

        let approval_approved = spec_with(
            "approval-approved",
            "approval.*",
            HookCondition {
                outcome: Some("approved".to_owned()),
                ..HookCondition::default()
            },
        );
        assert!(!approval_approved.matches(&pending));
        assert!(approval_approved.matches(&approved));

        let turn_ended = sample_event(HookEventKind::TurnEnded, None);
        let turn_codex = spec_with(
            "turn-codex",
            "turn.*",
            HookCondition {
                provider: Some("codex".to_owned()),
                ..HookCondition::default()
            },
        );
        assert!(
            turn_codex.matches(&turn_ended),
            "provider reads data.turn.provider on turn.ended"
        );
        assert!(turn_codex.matches(&sample_event(HookEventKind::TurnStarted, None)));
        assert!(
            !spec_with(
                "turn-claude",
                "turn.*",
                HookCondition {
                    provider: Some("claude".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&turn_ended)
        );
        assert!(
            spec_with(
                "turn-user",
                "turn.*",
                HookCondition {
                    origin: Some("user".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&turn_ended)
        );
        assert!(
            !spec_with(
                "turn-wake",
                "turn.*",
                HookCondition {
                    origin: Some("background_wake".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&turn_ended)
        );
        assert!(
            spec_with(
                "turn-completed",
                "turn.*",
                HookCondition {
                    outcome: Some("completed".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&turn_ended)
        );
        assert!(
            spec_with(
                "turn-status-completed",
                "turn.*",
                HookCondition {
                    status: Some("completed".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&turn_ended)
        );

        let task_failed = hook_event(
            HookEventKind::BackgroundTaskFinished,
            Some("t1"),
            json!({ "status": "failed", "exit_code": 1 }),
        );
        let task_failed_spec = spec_with(
            "task-failed",
            "background_task.*",
            HookCondition {
                status: Some("failed".to_owned()),
                ..HookCondition::default()
            },
        );
        assert!(task_failed_spec.matches(&task_failed));
        assert!(
            !task_failed_spec.matches(&sample_event(HookEventKind::BackgroundTaskFinished, None))
        );
        assert!(
            spec_with("task-any", "background_task.*", HookCondition::default())
                .matches(&sample_event(HookEventKind::BackgroundTaskStarted, None))
        );

        let committed = hook_event(
            HookEventKind::ChangesCommitted,
            Some("t1"),
            json!({ "workspace_id": "ws-alpha", "branch": "main", "head": "abc" }),
        );
        assert!(
            spec_with(
                "ws",
                "changes.*",
                HookCondition {
                    workspace_id: Some("ws-alpha".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&committed)
        );
        assert!(
            !spec_with(
                "ws-other",
                "changes.*",
                HookCondition {
                    workspace_id: Some("ws-beta".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&committed)
        );
        assert!(
            spec_with(
                "ws-contains",
                "changes.*",
                HookCondition {
                    workspace_id_contains: Some("alpha".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&committed)
        );
        assert!(
            !spec_with(
                "ws-contains-miss",
                "changes.*",
                HookCondition {
                    workspace_id_contains: Some("beta".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&committed)
        );

        let action = sample_event(HookEventKind::ActionApprovalWaiting, None);
        assert!(
            spec_with(
                "action-ws",
                "action_approval.*",
                HookCondition {
                    workspace_id: Some("test-workspace".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&action)
        );

        let thread_from_envelope = hook_event(
            HookEventKind::ApprovalWaiting,
            Some("thread-env"),
            json!({ "status": "pending" }),
        );
        assert!(
            spec_with(
                "t-env",
                "approval.*",
                HookCondition {
                    thread_id: Some("thread-env".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&thread_from_envelope)
        );
        assert!(
            !spec_with(
                "t-other",
                "approval.*",
                HookCondition {
                    thread_id: Some("thread-other".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&thread_from_envelope)
        );
        let thread_from_data = hook_event(
            HookEventKind::ApprovalWaiting,
            None,
            json!({ "thread_id": "thread-data", "status": "pending" }),
        );
        assert!(
            spec_with(
                "t-data",
                "approval.*",
                HookCondition {
                    thread_id: Some("thread-data".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&thread_from_data)
        );

        let all = spec_with(
            "all",
            "turn.*",
            HookCondition {
                outcome: Some("completed".to_owned()),
                provider: Some("codex".to_owned()),
                origin: Some("user".to_owned()),
                thread_id: Some("test-thread".to_owned()),
                ..HookCondition::default()
            },
        );
        assert!(all.matches(&turn_ended));
        assert!(
            !spec_with(
                "wrong",
                "turn.*",
                HookCondition {
                    outcome: Some("completed".to_owned()),
                    provider: Some("claude".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&turn_ended)
        );

        let browser = sample_event(HookEventKind::BrowserApprovalWaiting, None);
        assert!(
            spec_with(
                "browser-wait",
                "browser_approval.*",
                HookCondition {
                    status: Some("pending".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&browser)
        );
        assert!(
            spec_with(
                "browser-resolved",
                "browser_approval.*",
                HookCondition {
                    status: Some("approved".to_owned()),
                    ..HookCondition::default()
                }
            )
            .matches(&sample_event(HookEventKind::BrowserApprovalResolved, None))
        );

        let mut disabled = exact_pending;
        disabled.enabled = false;
        assert!(!disabled.matches(&pending), "disabled specs never match");
    }

    #[test]
    fn matches_conditions_on_real_derived_nested_payloads() {
        let thread = Thread {
            thread_id: "t1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            status: ThreadStatus::Idle,
            provider: "codex".to_owned(),
            ..Thread::default()
        };
        let reg = registry();
        let thread_started = derive_one(
            &reg,
            &ServerEvent::ThreadCreated {
                thread: thread.clone(),
            },
            HookEventKind::ThreadStarted,
        );

        let reg = registry();
        let mut working = thread.clone();
        working.status = ThreadStatus::Working;
        reg.derive_events("t1:0", &ServerEvent::ThreadCreated { thread: working }, 10);
        let status_changed = derive_one(
            &reg,
            &ServerEvent::ThreadUpdated {
                thread: thread.clone(),
            },
            HookEventKind::ThreadStatusChanged,
        );

        let workspace = Workspace {
            workspace_id: "ws-1".to_owned(),
            status: WorkspaceStatus::Cleaned,
            ..Workspace::default()
        };
        let reg = registry();
        let workspace_updated = derive_one(
            &reg,
            &ServerEvent::WorkspaceUpdated { workspace },
            HookEventKind::WorkspaceUpdated,
        );

        let run = SubagentRun {
            subagent_id: "sub1".to_owned(),
            thread_id: "t1".to_owned(),
            parent_turn_id: Some("turn1".to_owned()),
            provider: "codex".to_owned(),
            status: SubagentStatus::Running,
            ..SubagentRun::default()
        };
        let reg = registry();
        let subagent_started = derive_one(
            &reg,
            &ServerEvent::SubagentStarted { run },
            HookEventKind::SubagentStarted,
        );

        let task = BackgroundTaskSummary {
            task_id: "task1".to_owned(),
            thread_id: "t1".to_owned(),
            turn_id: "turn1".to_owned(),
            status: BackgroundTaskStatus::Running,
            title: "Background task".to_owned(),
            ..BackgroundTaskSummary::default()
        };
        let reg = registry();
        let background_started = derive_one(
            &reg,
            &ServerEvent::BackgroundTaskUpdated { task },
            HookEventKind::BackgroundTaskStarted,
        );

        let action = ActionApproval {
            approval_id: "aa1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            thread_id: Some("t1".to_owned()),
            status: ActionApprovalStatus::Pending,
            ..ActionApproval::default()
        };
        let reg = registry();
        let action_waiting = derive_one(
            &reg,
            &ServerEvent::ActionApprovalRequested {
                approval: action,
                workspace_id: "ws-1".to_owned(),
                pty_session_id: None,
            },
            HookEventKind::ActionApprovalWaiting,
        );

        let mut question = approval(ApprovalKind::UserInputQuestion);
        question.status = ApprovalStatus::Answered;
        let reg = registry();
        let question_resolved = derive_one(
            &reg,
            &ServerEvent::ApprovalResolved { approval: question },
            HookEventKind::QuestionResolved,
        );

        let nested_thread = hook_event(
            HookEventKind::ThreadStarted,
            None,
            json!({ "thread": { "thread_id": "thread-nested" } }),
        );

        let cases: Vec<(&str, &HookEvent, HookCondition, bool)> = vec![
            (
                "thread.started provider matches data.thread.provider",
                &thread_started,
                HookCondition {
                    provider: Some("codex".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "thread.started provider mismatch",
                &thread_started,
                HookCondition {
                    provider: Some("claude".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "thread.started status matches data.thread.status",
                &thread_started,
                HookCondition {
                    status: Some("idle".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "thread.started status mismatch",
                &thread_started,
                HookCondition {
                    status: Some("working".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "thread.started workspace_id matches data.thread.workspace_id",
                &thread_started,
                HookCondition {
                    workspace_id: Some("ws-1".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "thread.started workspace_id mismatch",
                &thread_started,
                HookCondition {
                    workspace_id: Some("ws-2".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "thread.started workspace_id_contains matches",
                &thread_started,
                HookCondition {
                    workspace_id_contains: Some("ws-".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "thread.started workspace_id_contains mismatch",
                &thread_started,
                HookCondition {
                    workspace_id_contains: Some("other".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "thread.status_changed status matches data.to",
                &status_changed,
                HookCondition {
                    status: Some("idle".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "thread.status_changed previous data.from is not a status match",
                &status_changed,
                HookCondition {
                    status: Some("working".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "thread.status_changed provider matches data.thread.provider",
                &status_changed,
                HookCondition {
                    provider: Some("codex".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "workspace.updated workspace_id matches data.workspace.workspace_id",
                &workspace_updated,
                HookCondition {
                    workspace_id: Some("ws-1".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "workspace.updated workspace_id_contains matches",
                &workspace_updated,
                HookCondition {
                    workspace_id_contains: Some("ws-".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "workspace.updated workspace_id mismatch",
                &workspace_updated,
                HookCondition {
                    workspace_id: Some("ws-2".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "workspace.updated status matches data.to/data.workspace.status",
                &workspace_updated,
                HookCondition {
                    status: Some("cleaned".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "workspace.updated status mismatch",
                &workspace_updated,
                HookCondition {
                    status: Some("active".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "subagent.started status matches data.run.status",
                &subagent_started,
                HookCondition {
                    status: Some("running".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "subagent.started status mismatch",
                &subagent_started,
                HookCondition {
                    status: Some("completed".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "subagent.started provider matches data.run.provider",
                &subagent_started,
                HookCondition {
                    provider: Some("codex".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "subagent.started provider mismatch",
                &subagent_started,
                HookCondition {
                    provider: Some("claude".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "background_task.started status matches data.task.status",
                &background_started,
                HookCondition {
                    status: Some("running".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "background_task.started status mismatch",
                &background_started,
                HookCondition {
                    status: Some("completed".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "background_task.started never fabricates a provider",
                &background_started,
                HookCondition {
                    provider: Some("codex".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "action_approval.waiting status matches data.approval.status",
                &action_waiting,
                HookCondition {
                    status: Some("pending".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "action_approval.waiting status mismatch",
                &action_waiting,
                HookCondition {
                    status: Some("allowed_once".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "action_approval.waiting workspace_id matches top-level/approval",
                &action_waiting,
                HookCondition {
                    workspace_id: Some("ws-1".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "action_approval.waiting workspace_id_contains matches",
                &action_waiting,
                HookCondition {
                    workspace_id_contains: Some("ws-".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "action_approval.waiting workspace_id mismatch",
                &action_waiting,
                HookCondition {
                    workspace_id: Some("ws-2".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "question.resolved status matches wrapped status",
                &question_resolved,
                HookCondition {
                    status: Some("answered".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "question.resolved outcome keeps status fallback",
                &question_resolved,
                HookCondition {
                    outcome: Some("answered".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "question.resolved status mismatch",
                &question_resolved,
                HookCondition {
                    status: Some("pending".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
            (
                "thread_id reads data.thread.thread_id when envelope is absent",
                &nested_thread,
                HookCondition {
                    thread_id: Some("thread-nested".to_owned()),
                    ..HookCondition::default()
                },
                true,
            ),
            (
                "thread_id nested mismatch",
                &nested_thread,
                HookCondition {
                    thread_id: Some("other-thread".to_owned()),
                    ..HookCondition::default()
                },
                false,
            ),
        ];

        for (name, event, when, expected) in cases {
            assert_eq!(when.matches(event), expected, "{name}");
        }
    }

    #[tokio::test]
    async fn enqueues_wildcard_and_conditional_hooks_per_matching_event() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let specs = vec![
            spec_with(
                "failed-tasks",
                "background_task.*",
                HookCondition {
                    status: Some("failed".to_owned()),
                    ..HookCondition::default()
                },
            ),
            spec_with(
                "completed-turns",
                "turn.*",
                HookCondition {
                    outcome: Some("completed".to_owned()),
                    ..HookCondition::default()
                },
            ),
            spec_with(
                "codex-turns",
                "turn.*",
                HookCondition {
                    provider: Some("codex".to_owned()),
                    ..HookCondition::default()
                },
            ),
        ];
        let registry = HookRegistry::new(specs, None, dir.path().to_path_buf());
        let mut first = Turn {
            turn_id: "turn1".to_owned(),
            thread_id: "t1".to_owned(),
            ordinal: 1,
            status: TurnStatus::Running,
            provider: "codex".to_owned(),
            ..Turn::default()
        };
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut tracker = registry.begin_tracker_view().await;
        registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut tracker,
                "t1",
                1,
                &ServerEvent::TurnStarted {
                    turn: first.clone(),
                },
                10,
            )
            .await
            .expect("enqueue started");
        first.status = TurnStatus::Completed;
        registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut tracker,
                "t1",
                2,
                &ServerEvent::TurnCompleted {
                    turn: first.clone(),
                },
                20,
            )
            .await
            .expect("enqueue completed");
        registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut tracker,
                "t1",
                3,
                &ServerEvent::BackgroundTaskUpdated {
                    task: background_task("task1", BackgroundTaskStatus::Failed),
                },
                30,
            )
            .await
            .expect("enqueue task failed");
        transaction.commit().await.expect("commit");
        registry.commit_tracker_view(tracker);

        let claude = Turn {
            turn_id: "turn2".to_owned(),
            thread_id: "t1".to_owned(),
            ordinal: 2,
            status: TurnStatus::Completed,
            provider: "claude".to_owned(),
            ..Turn::default()
        };
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let mut tracker = registry.begin_tracker_view().await;
        registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
                &mut tracker,
                "t1",
                4,
                &ServerEvent::TurnCompleted { turn: claude },
                40,
            )
            .await
            .expect("enqueue claude turn");
        transaction.commit().await.expect("commit");
        registry.commit_tracker_view(tracker);

        let rows = sqlx::query(
            "SELECT payload_json, dedupe_key FROM outbox_effects WHERE effect_type = 'run_hook'",
        )
        .fetch_all(storage.read_pool())
        .await
        .expect("run_hook rows");
        let mut by_hook: HashMap<String, Vec<String>> = HashMap::new();
        let mut dedupe_keys = HashSet::new();
        for row in rows {
            let payload: Value =
                serde_json::from_str(&row.get::<String, _>("payload_json")).expect("payload");
            let hook_id = payload["hook_id"].as_str().expect("hook id").to_owned();
            let event_name = payload["event"]["event"]
                .as_str()
                .expect("event name")
                .to_owned();
            by_hook.entry(hook_id).or_default().push(event_name);
            dedupe_keys.insert(
                row.get::<Option<String>, _>("dedupe_key")
                    .expect("dedupe key"),
            );
        }
        assert_eq!(
            dedupe_keys.len(),
            5,
            "each matching concrete event dedupes separately"
        );
        let mut codex = by_hook.remove("codex-turns").expect("codex turns");
        codex.sort();
        assert_eq!(codex, vec!["turn.ended", "turn.started"]);
        let mut completed = by_hook.remove("completed-turns").expect("completed turns");
        completed.sort();
        assert_eq!(completed, vec!["turn.ended", "turn.ended"]);
        assert_eq!(
            by_hook.remove("failed-tasks").expect("failed tasks"),
            vec!["background_task.finished"]
        );
        assert!(by_hook.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_hook_handler_rechecks_when_conditions() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let spec = spec_with(
            "turn-failed",
            "turn.*",
            HookCondition {
                outcome: Some("failed".to_owned()),
                ..HookCondition::default()
            },
        );
        let spec = HookSpec {
            command: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "printf ran > ran.txt".to_owned()],
            ..spec
        };
        let registry = HookRegistry::new(vec![spec], None, dir.path().to_path_buf());
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        outbox.register(
            "run_hook",
            Arc::new(RunHookHandler {
                handle: tokio::runtime::Handle::current(),
                storage: storage.clone(),
                hooks: registry.clone(),
            }),
        );
        let marker = dir.path().join("ran.txt");
        let mut event = hook_event(
            HookEventKind::TurnEnded,
            Some("t1"),
            json!({ "outcome": "completed" }),
        );
        outbox
            .enqueue(
                "run_hook",
                Some("skipped"),
                json!({ "hook_id": "turn-failed", "event": event }),
                0,
            )
            .await
            .expect("enqueue mismatch");
        assert!(
            outbox
                .run_once(crate::now_ms())
                .await
                .expect("run mismatch")
                .is_some()
        );
        assert!(
            !marker.exists(),
            "a stale or mismatched when condition must skip the command"
        );

        event.event_id = "t1:2".to_owned();
        event.data = json!({ "outcome": "failed" });
        outbox
            .enqueue(
                "run_hook",
                Some("matched"),
                json!({ "hook_id": "turn-failed", "event": event }),
                0,
            )
            .await
            .expect("enqueue match");
        assert!(
            outbox
                .run_once(crate::now_ms())
                .await
                .expect("run match")
                .is_some()
        );
        assert!(
            marker.exists(),
            "a matching when condition runs the command"
        );
    }
}
