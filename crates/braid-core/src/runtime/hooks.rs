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
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_protocol::domain::{
    ApprovalKind, BackgroundTaskStatus, ServerEvent, ThreadStatus, TurnStatus, WorkspaceStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::error::CoreError;
use crate::runtime::worker::{EffectHandler, Heartbeat, OutboxWorker};
use crate::storage::Storage;

/// Version of the JSON envelope written to a hook's standard input.
pub const HOOK_VERSION: &str = "braid.hook.v1";

/// Only this many host-level hooks are accepted.
pub const MAX_HOOKS: usize = 32;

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
    #[serde(rename = "collab.guardrail_blocked")]
    CollabGuardrailBlocked,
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
        Self::CollabGuardrailBlocked,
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
            Self::CollabGuardrailBlocked => "collab.guardrail_blocked",
        }
    }
}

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
    pub event: HookEventKind,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: HookCwd,
    pub timeout: Duration,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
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
    /// The transition tracker, in-process subscription channel and proxy environment stay attached
    /// to the same registry, so a hot reload neither loses observed state nor disconnects built-in
    /// subscribers.
    pub fn replace_specs(&self, specs: Vec<HookSpec>) -> Result<(), CoreError> {
        if specs.len() > MAX_HOOKS {
            return Err(CoreError::InvalidInput(format!(
                "at most {MAX_HOOKS} hooks may be declared"
            )));
        }
        let mut seen = HashSet::with_capacity(specs.len());
        for spec in &specs {
            if spec.id.trim().is_empty() {
                return Err(CoreError::InvalidInput(
                    "hook id must not be empty".to_owned(),
                ));
            }
            if !seen.insert(spec.id.as_str()) {
                return Err(CoreError::InvalidInput(format!(
                    "hook id `{}` is declared more than once",
                    spec.id
                )));
            }
        }
        *self.specs.write_or_recover() = specs;
        Ok(())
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

    /// Derive every hook event carried by one committed server event.
    pub(crate) fn derive_events(
        &self,
        event_id: &str,
        event: &ServerEvent,
        now: i64,
    ) -> Vec<HookEvent> {
        let mut tracker = self.tracker();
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
                if tracker.terminal_turns.insert(&turn.turn_id) {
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
                if is_terminal_turn(turn.status) && tracker.terminal_turns.insert(&turn.turn_id) {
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
            ServerEvent::CollabGuardrailBlocked {
                run_id,
                reason,
                detail,
            } => {
                derived.push(self.event(
                    HookEventKind::CollabGuardrailBlocked,
                    event_id,
                    None,
                    None,
                    json!({
                        "run_id": run_id,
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
    pub(crate) async fn enqueue_in_tx(
        &self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        outbox: &OutboxWorker,
        thread_id: &str,
        seq: i64,
        event: &ServerEvent,
        now: i64,
    ) -> Result<Vec<HookEvent>, CoreError> {
        let event_id = format!("{thread_id}:{seq}");
        let derived = self.derive_events(&event_id, event, now);
        let specs = self.specs();
        for hook_event in &derived {
            for spec in specs
                .iter()
                .filter(|spec| spec.enabled && spec.event == hook_event.event)
            {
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
    /// transaction. The synthetic event id still gives retries one stable dedupe key.
    pub(crate) async fn enqueue_detached(
        &self,
        outbox: &OutboxWorker,
        event: &ServerEvent,
        now: i64,
    ) -> Result<(), CoreError> {
        let event_id = format!("detached:{}", uuid::Uuid::now_v7());
        let derived = self.derive_events(&event_id, event, now);
        let result = self.enqueue_detached_events(outbox, &derived).await;
        self.publish_events(&derived);
        result
    }

    /// Derive and enqueue a detached event of one kind that no [`ServerEvent`] derives.
    ///
    /// Session checkout commits and pushes happen outside the actor, so they use the same
    /// workspace-scoped delivery as [`Self::enqueue_detached`] with an explicitly built event.
    pub(crate) async fn enqueue_detached_kind(
        &self,
        outbox: &OutboxWorker,
        kind: HookEventKind,
        thread_id: Option<&str>,
        data: Value,
        now: i64,
    ) -> Result<(), CoreError> {
        let event_id = format!("detached:{}", uuid::Uuid::now_v7());
        let event = self.event(kind, &event_id, thread_id, None, data, now);
        let result = self.enqueue_detached_events(outbox, &[event.clone()]).await;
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
            for spec in specs
                .iter()
                .filter(|spec| spec.enabled && spec.event == hook_event.event)
            {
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
        if !spec.enabled || spec.event != event.event {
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
        if id.is_empty() {
            return Err(invalid(path, format!("{label} has an empty id")));
        }
        if id.len() > 64
            || !id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
        {
            return Err(invalid(
                path,
                format!("{label} id `{id}` must use only letters, digits, `-` and `_`"),
            ));
        }
        if !seen.insert(id.clone()) {
            return Err(invalid(
                path,
                format!("hook id `{id}` is declared more than once"),
            ));
        }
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
            event: hook.event,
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

/// Build the synthetic event used by `braid hooks test`.
pub fn sample_event(kind: HookEventKind, host_id: Option<String>) -> HookEvent {
    HookEvent {
        hook_version: HOOK_VERSION.to_owned(),
        event: kind,
        event_id: "test:0".to_owned(),
        occurred_at: crate::now_ms(),
        host_id,
        thread_id: Some("test-thread".to_owned()),
        turn_id: Some("test-turn".to_owned()),
        data: match kind {
            HookEventKind::ThreadStatusChanged => json!({ "from": "working", "to": "idle" }),
            HookEventKind::TurnEnded => json!({ "outcome": "completed" }),
            HookEventKind::QuestionWaiting => json!({ "questions": [] }),
            HookEventKind::ThreadRenamed => {
                json!({ "thread": { "thread_id": "test-thread", "title": "Renamed thread" } })
            }
            HookEventKind::ProjectDeleted => json!({ "project_id": "test-project" }),
            HookEventKind::WorkspaceUpdated => json!({
                "from": "active",
                "to": "cleaned",
                "workspace": {
                    "workspace_id": "test-workspace",
                    "project_id": "test-project",
                    "status": "cleaned",
                },
            }),
            HookEventKind::CheckpointCreated => json!({
                "checkpoint": {
                    "checkpoint_id": "test-checkpoint",
                    "thread_id": "test-thread",
                    "turn_id": "test-turn",
                    "kind": "turn",
                },
            }),
            HookEventKind::CheckpointRestored => json!({
                "restore_mode": "files_and_conversation",
                "rolled_back_turn_ids": ["test-turn"],
                "restored_turn_ids": ["previous-turn"],
            }),
            HookEventKind::PullRequestsUpdated => json!({ "pull_requests": [] }),
            HookEventKind::QueueChanged => json!({
                "queue_held": false,
                "queued_turn_ids": [],
            }),
            HookEventKind::SubagentStarted => json!({
                "run": {
                    "subagent_id": "test-subagent",
                    "thread_id": "test-thread",
                    "status": "running",
                },
            }),
            HookEventKind::SubagentCompleted => json!({
                "status": "completed",
                "run": {
                    "subagent_id": "test-subagent",
                    "thread_id": "test-thread",
                    "status": "completed",
                },
            }),
            HookEventKind::ProvidersUpdated => json!({ "providers": [] }),
            HookEventKind::RemoteHostsUpdated => json!({ "hosts": [] }),
            HookEventKind::BrowserSessionOpenedByAgent => json!({
                "session": {
                    "session_id": "test-browser-session",
                    "space_id": "test-browser-space",
                    "thread_id": "test-thread",
                    "url": "https://example.test",
                },
                "project_id": "test-project",
            }),
            HookEventKind::BackgroundTaskStarted => json!({
                "task": {
                    "task_id": "test-task",
                    "thread_id": "test-thread",
                    "turn_id": "test-turn",
                    "status": "running",
                    "title": "Background task",
                },
            }),
            HookEventKind::BackgroundTaskFinished => json!({
                "status": "completed",
                "exit_code": 0,
                "task": {
                    "task_id": "test-task",
                    "thread_id": "test-thread",
                    "turn_id": "test-turn",
                    "status": "completed",
                    "title": "Background task",
                    "exit_code": 0,
                },
            }),
            HookEventKind::BrowserApprovalWaiting => json!({
                "approval": {
                    "approval_id": "test-approval",
                    "session_id": "test-browser-session",
                    "thread_id": "test-thread",
                    "turn_id": "test-turn",
                    "action_kind": "upload_file",
                    "target_origin": "https://example.test",
                    "status": "pending",
                },
            }),
            HookEventKind::BrowserApprovalResolved => json!({
                "status": "approved",
                "approval": {
                    "approval_id": "test-approval",
                    "session_id": "test-browser-session",
                    "thread_id": "test-thread",
                    "turn_id": "test-turn",
                    "action_kind": "upload_file",
                    "target_origin": "https://example.test",
                    "status": "approved",
                },
            }),
            HookEventKind::CollabGuardrailBlocked => json!({
                "run_id": "test-run",
                "reason": "read_only",
                "detail": "blocked a write tool call",
            }),
            _ => json!({}),
        },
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
    event: HookEventKind,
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
}

fn invalid(path: &Path, message: String) -> CoreError {
    CoreError::InvalidInput(format!("hooks file `{}`: {message}", path.display()))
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
    let limit = limit.clamp(1, 200) as i64;
    let rows = sqlx::query(
        "SELECT payload_json, status, retry_count, created_at, updated_at \
         FROM outbox_effects WHERE effect_type = 'run_hook' \
         ORDER BY created_at DESC, effect_id DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(storage.read_pool())
    .await?;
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
#[derive(Default)]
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
}

/// Bounded status map used by the transition tracker.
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
#[derive(Default)]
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

#[cfg(test)]
mod tests {
    use super::*;
    use braid_protocol::browser::{
        BrowserApproval, BrowserApprovalActionKind, BrowserApprovalStatus, BrowserDownload,
        BrowserDownloadProgress, BrowserSubagentStep,
    };
    use braid_protocol::domain::{
        Approval, ApprovalRequest, ApprovalStatus, BackgroundTaskSummary, CheckpointRecord,
        RestoreMode, SubagentItem, SubagentItemKind, SubagentRun, SubagentStatus, Thread,
        ToolCallProgress, Turn, Workspace,
    };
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
            collab_run_id: None,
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
        assert_eq!(specs[0].event, HookEventKind::ApprovalWaiting);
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
            event: HookEventKind::ApprovalWaiting,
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
            event: HookEventKind::TurnEnded,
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
            event: HookEventKind::TurnEnded,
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
            event: HookEventKind::ApprovalWaiting,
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
            let derived = registry
                .enqueue_in_tx(&mut transaction, &outbox, "t1", seq, &event, 10)
                .await
                .expect("enqueue");
            assert_eq!(derived.len(), 1);
            transaction.commit().await.expect("commit");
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
            event: HookEventKind::ApprovalWaiting,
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
            Some(HookEventKind::ApprovalWaiting)
        );

        let duplicate =
            registry.derive_events("t1:3", &ServerEvent::ThreadUpdated { thread: idle }, 30);
        assert!(
            duplicate.is_empty(),
            "tracker state must survive spec replacement"
        );

        let duplicate_specs = vec![approval_waiting_spec("same"), approval_waiting_spec("same")];
        assert!(registry.replace_specs(duplicate_specs).is_err());
        assert_eq!(
            registry.specs().len(),
            1,
            "a rejected replacement keeps the previous specs"
        );

        let requested = ServerEvent::ApprovalRequested {
            approval: approval(ApprovalKind::ToolApproval),
        };
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let derived = registry
            .enqueue_in_tx(&mut transaction, &outbox, "t1", 1, &requested, 40)
            .await
            .expect("enqueue");
        transaction.commit().await.expect("commit");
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
        let derived = registry
            .enqueue_in_tx(&mut transaction, &outbox, "t1", 2, &resolved, 50)
            .await
            .expect("enqueue");
        transaction.commit().await.expect("commit");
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
    async fn builtin_subscriber_does_not_block_or_fail_command() {
        let dir = tempfile::tempdir().expect("temp dir");
        let storage = test_storage(&dir).await;
        let outbox = OutboxWorker::new(storage.clone(), Duration::from_secs(30));
        let registry = HookRegistry::new(Vec::new(), None, dir.path().to_path_buf());

        let dropped = registry.subscribe_events();
        drop(dropped);

        let mut stalled = registry.subscribe_events();
        let mut transaction = storage.write_pool().begin().await.expect("transaction");
        let derived = registry
            .enqueue_in_tx(
                &mut transaction,
                &outbox,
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
        assert!(matches!(
            stalled.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
        ));

        let mut rollback_subscriber = registry.subscribe_events();
        let mut rolled_back = storage.write_pool().begin().await.expect("transaction");
        let rolled_back_event = registry
            .enqueue_in_tx(
                &mut rolled_back,
                &outbox,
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
        assert!(matches!(
            rollback_subscriber.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));

        let mut committed = storage.write_pool().begin().await.expect("transaction");
        let approved = registry
            .enqueue_in_tx(
                &mut committed,
                &outbox,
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
            &ServerEvent::CollabGuardrailBlocked {
                run_id: "run1".to_owned(),
                reason: "read_only".to_owned(),
                detail: "blocked a write tool call".to_owned(),
            },
            100,
        );
        assert_eq!(blocked[0].event, HookEventKind::CollabGuardrailBlocked);
        assert_eq!(blocked[0].data["run_id"], "run1");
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
        }
        for kind in [
            HookEventKind::ThreadRenamed,
            HookEventKind::ProjectDeleted,
            HookEventKind::WorkspaceUpdated,
            HookEventKind::CheckpointCreated,
            HookEventKind::CheckpointRestored,
            HookEventKind::PullRequestsUpdated,
            HookEventKind::QueueChanged,
            HookEventKind::SubagentStarted,
            HookEventKind::SubagentCompleted,
            HookEventKind::ProvidersUpdated,
            HookEventKind::RemoteHostsUpdated,
            HookEventKind::BrowserSessionOpenedByAgent,
            HookEventKind::BackgroundTaskStarted,
            HookEventKind::BackgroundTaskFinished,
            HookEventKind::BrowserApprovalWaiting,
            HookEventKind::BrowserApprovalResolved,
            HookEventKind::CollabGuardrailBlocked,
        ] {
            let event = sample_event(kind, None);
            assert!(
                event.data.as_object().is_some_and(|data| !data.is_empty()),
                "{} must have meaningful sample data",
                kind.as_str()
            );
        }
    }
}
