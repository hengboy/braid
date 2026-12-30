//! Native adapter for the OpenCode v2 HTTP and server-sent-event protocol.
//!
//! OpenCode exposes a loopback HTTP server instead of a stdio conversation. The adapter attaches to
//! an operator-provided server through `OPENCODE_SERVER_URL`, or starts and owns a child running
//! `opencode serve --hostname 127.0.0.1 --port 0` and reads the announced URL and one-time
//! password from that child's stdout. Every request carries HTTP Basic credentials for the fixed
//! `opencode` user.
//!
//! A turn subscribes to `GET /api/event` and waits for `server.connected` before it creates a
//! session and posts the prompt, so the server never publishes an event of the turn to a stream the
//! adapter has not attached yet. A stream that ends before the execution finishes is reconciled
//! against `GET /api/session/{id}/message`, which recovers the persisted answer and completes the
//! turn instead of leaving it hanging. One managed child is shared by every turn of an adapter so a
//! resumed session keeps its server; `close_session` only releases its session state, the idle
//! reaper stops an unused server and dropping the adapter terminates it.

use braid_core::sync::MutexRecovery;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::provider_message::sanitize_provider_message;
use async_trait::async_trait;
use braid_core::config::OpenCodeMcpPolicy;
use braid_core::ports::{
    AdapterError, NormalizedAgentEvent, ProviderAdapter, ProviderSessionCleanup, SteerAck,
    SteerInput, TurnContext, TurnHandle, UserInputAnswers, WaitOutcome,
};
use braid_core::runtime::background_tasks;
use braid_protocol::domain::{
    ApprovalDecision, ApprovalKind, ApprovalRequest, BackgroundTaskSource, BackgroundTaskStatus,
    BackgroundTaskSummary, PermissionMode, SubagentCapabilities, SubagentItemKind, SubagentStatus,
    TurnUsage, TurnWaitKind,
};
use braid_protocol::host::{
    ModelDescriptor, ProviderCapabilities, ProviderHealth, ProviderHealthStatus,
};
use braid_protocol::http::AgentExtensionKind;
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use tokio::process::ChildStdin;
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::AbortHandle;

use crate::acp::browser_mcp::{self, BrowserMcpAccess, BrowserMcpBinding};
use crate::agent_session_cleanup;
use crate::executable;
use crate::extensions::list_agent_extensions;
use crate::process::{
    self, ActivityMonitor, ActivityStage, ManagedProcess, WaitLease, WatchdogTimeouts,
};

use super::coalesce::{TextBatch, TextBuffer};
use super::invocation::{self, Catalog};
use super::mcp_policy;
use super::protocol;

/// HTTP Basic user every OpenCode request authenticates with.
const BASIC_USER: &str = "opencode";

/// Environment variable naming an already running server.
const ATTACHED_URL_ENV: &str = "OPENCODE_SERVER_URL";

/// Environment variable holding that server's password.
const PASSWORD_ENV: &str = "OPENCODE_SERVER_PASSWORD";

/// Argument vector that starts a loopback server on an arbitrary port.
const MANAGED_ARGS: [&str; 5] = ["serve", "--hostname", "127.0.0.1", "--port", "0"];

/// Pool key of the no-access server discovery probes and forks talk to.
const PROBE_SERVER_KEY: &str = "probe";

/// Pool key of the shared Agent Team leaf server.
const LEAF_SERVER_KEY: &str = "leaf";

/// Maximum number of managed servers kept in the adapter pool before the least recently used
/// idle entry is terminated.
const MAX_MANAGED_SERVERS: usize = 8;

/// Rebuild a managed server when its injected scoped browser token is this close to expiry.
const BROWSER_TOKEN_REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;

/// Model offered while the server catalog cannot be read.
const PLACEHOLDER_MODEL_ID: &str = "opencode/default";

/// Longest wait for the server announcement or the first stream frame.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Longest time the turn-end title read may spend, so a stalled session read cannot noticeably
/// delay the terminal event.
const TITLE_TIMEOUT: Duration = Duration::from_secs(2);

/// Longest time one best-effort session interrupt may spend before cancel moves on.
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(3);

/// Longest time one background-job cancel may spend before the command reports failure.
///
/// The runtime rejects `background_task_cancel` when this call fails, so the budget stays short: a
/// provider that never answers must not leave the task's stop pending indefinitely.
const JOB_CANCEL_TIMEOUT: Duration = Duration::from_secs(3);

/// Longest time discovery keeps polling a model catalog the server still reports as empty.
const CATALOG_TIMEOUT: Duration = Duration::from_secs(4);

/// Bounded settle window for an on-demand read that had to start a fresh managed server.
///
/// A spawned `opencode serve` can take longer to settle than an attached or already running one;
/// this window stays bounded while giving the cold start room to publish its real catalog before
/// the on-demand refresh falls back to the neutral descriptor.
const ON_DEMAND_SPAWN_CATALOG_TIMEOUT: Duration = Duration::from_secs(15);

/// Pause between catalog reads while a freshly started server is still loading its providers.
const CATALOG_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// How long an idle parent waits for its wake run after the last live child session ended.
///
/// The provider injects the synthetic result and starts the wake run within milliseconds of the
/// child session going idle; the grace only covers a wake that follows that terminal frame after
/// the adapter already saw the parent execution finish.
const TURN_WAKE_GRACE: Duration = Duration::from_secs(5);

/// Default absolute deadline for one live-child background wait.
const DEFAULT_BACKGROUND_WAIT_TIMEOUT: Duration = Duration::from_secs(3600);

/// Bounded wait between a provider wake starting and the host attaching a new turn.
///
/// Matches the default background wait budget: a wake queued behind a long active turn stays
/// buffered until that turn settles, while an ignored wake still expires on its own.
const WAKE_ATTACH_TIMEOUT: Duration = Duration::from_secs(3600);

/// Bounded raw-frame buffer kept while a provider wake execution awaits host attachment.
const MAX_WAKE_BUFFER_FRAMES: usize = 2048;
const MAX_WAKE_BUFFER_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of live child references one wait event carries.
const MAX_WAIT_REFERENCES: usize = 64;

/// Epoch milliseconds now.
fn epoch_ms_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Epoch milliseconds `duration` after now, used as a wait lease deadline on the wire.
fn epoch_ms_after(duration: Duration) -> i64 {
    epoch_ms_now().saturating_add(duration.as_millis() as i64)
}

/// Whether a scoped token expires soon enough that a managed server must be rebuilt.
fn token_nearing_expiry(expires_at_ms: Option<i64>) -> bool {
    expires_at_ms.is_some_and(|expires_at| {
        epoch_ms_now() >= expires_at.saturating_sub(BROWSER_TOKEN_REFRESH_MARGIN_MS)
    })
}

/// One active wait published for an OpenCode turn.
struct ActiveWait {
    wait_id: String,
    kind: TurnWaitKind,
    summary: String,
    references: Vec<String>,
    deadline_at: i64,
}

/// Per-turn cap on the assistant text kept to suppress a recovered answer prefix.
const MAX_STREAMED_TEXT_BYTES: usize = 1024 * 1024;

/// Capacity caps for one turn's subagent bookkeeping.
const MAX_PENDING_LAUNCHES: usize = 256;
const MAX_TRACKED_CHILDREN: usize = 128;
const MAX_RETAINED_FINISHED_CHILDREN: usize = 32;
const MAX_TRACKED_TOOL_NAMES: usize = 512;

/// How long a completed turn stays available for late replies before it is evicted.
const COMPLETED_TURN_GRACE: Duration = Duration::from_secs(60);

/// Hard cap on turns tracked per adapter, bounding memory when many turns complete quickly.
const MAX_TRACKED_TURNS: usize = 64;

/// Base URL and credentials of one OpenCode server.
struct ServerEndpoint {
    base_url: String,
    password: Option<String>,
}

impl ServerEndpoint {
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }
}

/// Whether two endpoints name the same server.
fn same_endpoint(left: &ServerEndpoint, right: &ServerEndpoint) -> bool {
    left.base_url == right.base_url
}

/// A managed or attached server the adapter talks to.
struct ManagedServer {
    endpoint: Arc<ServerEndpoint>,
    process: Arc<ManagedProcess>,
    /// Held so the child keeps its piped stdin open for as long as the server runs.
    _stdin: ChildStdin,
    /// Expiry of the scoped browser token baked into this server's config, when it carries one.
    expires_at_ms: Option<i64>,
    /// Last time a turn or discovery reused this server, for pool LRU eviction.
    last_used: Mutex<Instant>,
}

impl ManagedServer {
    /// Records that this server was just reused.
    fn touch(&self) {
        *self.last_used.lock_or_recover() = Instant::now();
    }

    /// Whether this server must be replaced instead of reused for the next turn.
    fn needs_rebuild(&self) -> bool {
        self.process.has_exited() || token_nearing_expiry(self.expires_at_ms)
    }
}

/// One child tool result that arrived before its child session (or its follow-up round) was known.
struct PendingToolResult {
    tool_call_id: String,
    background: bool,
    result_preview: Option<String>,
}

/// Live state of one child session under the parent turn.
struct ChildRun {
    parent_tool_call_id: Option<String>,
    /// Title and prompt of the launch, replayed when a follow-up round reopens the run.
    title: String,
    prompt: String,
    /// The child reported its own execution terminal, so it accepts no new approval.
    ended: bool,
    /// The parent-stream completion was already published, so it is never reported twice.
    completed: bool,
    /// The launching tool call already returned, so its success can no longer close the run.
    tool_finished: bool,
    /// The launcher returned a background acknowledgement instead of a blocking result.
    background: bool,
    /// Result preview a parent task tool call reported while the child was still running.
    result_preview: Option<String>,
}

/// Child sessions and their launching tool calls for one turn.
#[derive(Default)]
struct SubagentTracker {
    launches: VecDeque<protocol::PendingLaunch>,
    children: HashMap<String, ChildRun>,
    /// Tool names observed on `session.tool.input.started`, keyed by tool call id, so
    /// subsequent `session.tool.called` frames (which omit `name`) recover the tool name.
    tool_names: HashMap<String, String>,
    /// Follow-up tool calls that named an existing child session, keyed by tool call id.
    tool_call_to_child: HashMap<String, String>,
    /// Tool call ids that continued an existing child instead of creating one.
    follow_up_calls: HashSet<String>,
    /// Tool results that arrived before their child session was created or reopened.
    pending_tool_results: HashMap<String, PendingToolResult>,
}

/// What a newly registered child run reports to the parent stream.
struct StartedChild {
    subagent_id: String,
    parent_tool_call_id: Option<String>,
    title: String,
    prompt: String,
}

/// A child run that reached its terminal state in the parent stream.
struct FinishedChild {
    subagent_id: String,
    status: SubagentStatus,
    result_preview: Option<String>,
    error_code: Option<String>,
}

/// One launcher tool completion applied to the child tracker.
struct ToolResultOutcome {
    finished: Option<FinishedChild>,
    /// A start event that repairs the run's parent tool call after an exact child identity.
    calibrated: Option<StartedChild>,
}

impl SubagentTracker {
    fn record_tool_name(&mut self, tool_call_id: String, name: String) {
        if !self.tool_names.contains_key(&tool_call_id)
            && self.tool_names.len() >= MAX_TRACKED_TOOL_NAMES
            && let Some(key) = self.tool_names.keys().next().cloned()
        {
            self.tool_names.remove(&key);
        }
        self.tool_names.insert(tool_call_id, name);
    }

    fn tool_name(&self, tool_call_id: &str) -> Option<String> {
        self.tool_names.get(tool_call_id).cloned()
    }

    /// Drops a queued launch placeholder by tool call id.
    fn remove_launch(&mut self, tool_call_id: &str) {
        self.launches
            .retain(|entry| entry.tool_call_id != tool_call_id);
    }

    /// Remembers a parent task tool call until its child session is announced, or enriches an
    /// already-recorded launch when `session.tool.called` arrives with the full `input`.
    fn record_launch(&mut self, launch: protocol::PendingLaunch) {
        if !launch.tool_call_id.is_empty() {
            if self.tool_call_to_child.contains_key(&launch.tool_call_id) {
                return;
            }
            if let Some(existing) = self
                .launches
                .iter_mut()
                .find(|entry| entry.tool_call_id == launch.tool_call_id)
            {
                if !launch.prompt.is_empty() {
                    existing.prompt = launch.prompt;
                }
                if !launch.title.is_empty()
                    && !launch.title.eq_ignore_ascii_case("subagent")
                    && !launch.title.eq_ignore_ascii_case("task")
                {
                    existing.title = launch.title;
                }
                return;
            }
            if let Some(child) = self.children.values_mut().find(|run| {
                run.parent_tool_call_id.as_deref() == Some(launch.tool_call_id.as_str())
            }) {
                if child.prompt.is_empty() && !launch.prompt.is_empty() {
                    child.prompt = launch.prompt;
                }
                if child.title.is_empty() && !launch.title.is_empty() {
                    child.title = launch.title;
                }
                return;
            }
        }
        if self.launches.len() >= MAX_PENDING_LAUNCHES {
            self.launches.pop_front();
        }
        self.launches.push_back(launch);
    }

    /// Records a follow-up call that continues an existing child session.
    ///
    /// The call never takes a launch slot: any placeholder for it is dropped, the explicit
    /// call-to-child mapping is remembered, and a known child is relinked to the new call id.
    fn record_follow_up(&mut self, tool_call_id: &str, target_session_id: &str) {
        self.remove_launch(tool_call_id);
        self.follow_up_calls.insert(tool_call_id.to_owned());
        self.tool_call_to_child
            .insert(tool_call_id.to_owned(), target_session_id.to_owned());
        if let Some(child) = self.children.get_mut(target_session_id) {
            child.parent_tool_call_id = Some(tool_call_id.to_owned());
        }
    }

    /// Takes the launch that best matches a newly announced child session.
    ///
    /// A provider names the child session with the launch description as its title, so an exact
    /// non-generic title wins even when two launches were announced within a millisecond and the
    /// provider reports their `session.created` frames out of order. FIFO remains the fallback for
    /// a title-less provider or a title that cannot be matched.
    fn take_launch_for(&mut self, title: &str) -> Option<protocol::PendingLaunch> {
        let wanted = title.trim();
        if !wanted.is_empty()
            && let Some(index) = self.launches.iter().position(|launch| {
                let candidate = launch.title.trim();
                !candidate.is_empty()
                    && !candidate.eq_ignore_ascii_case("subagent")
                    && !candidate.eq_ignore_ascii_case("task")
                    && candidate.eq_ignore_ascii_case(wanted)
            })
        {
            return self.launches.remove(index);
        }
        self.launches.pop_front()
    }

    /// Registers a child session, preferring an explicit tool result or mapping over FIFO pairing.
    fn start_child(&mut self, session_id: &str, title: &str) -> StartedChild {
        let pending = self.pending_tool_results.remove(session_id);
        let known_call = self
            .tool_call_to_child
            .iter()
            .find(|(_, child)| child.as_str() == session_id)
            .map(|(tool_call_id, _)| tool_call_id.clone());
        let launch = if pending.is_some() || known_call.is_some() {
            None
        } else {
            self.take_launch_for(title)
        };
        let parent_tool_call_id = pending
            .as_ref()
            .map(|result| result.tool_call_id.clone())
            .or(known_call)
            .or_else(|| launch.as_ref().map(|launch| launch.tool_call_id.clone()));
        let title = if title.is_empty() {
            launch
                .as_ref()
                .map(|launch| launch.title.clone())
                .unwrap_or_default()
        } else {
            title.to_owned()
        };
        let prompt = launch
            .as_ref()
            .map(|launch| launch.prompt.clone())
            .unwrap_or_default();
        if let Some(tool_call_id) = &parent_tool_call_id {
            self.remove_launch(tool_call_id);
            self.tool_call_to_child
                .insert(tool_call_id.clone(), session_id.to_owned());
        }
        // A finished child no longer needs an unmatched launch, but completed runs stay briefly
        // so a follow-up round can reopen the same provider session; keep that set bounded.
        if !self.children.contains_key(session_id) && self.children.len() >= MAX_TRACKED_CHILDREN {
            let victim = self
                .children
                .iter()
                .find(|(_, run)| run.completed)
                .or_else(|| self.children.iter().find(|(_, run)| run.ended))
                .or_else(|| self.children.iter().next())
                .map(|(id, _)| id.clone());
            if let Some(victim) = victim {
                self.children.remove(&victim);
            }
        }
        let (tool_finished, background, result_preview) = match pending {
            Some(result) => (
                true,
                result.background,
                if result.background {
                    None
                } else {
                    result.result_preview
                },
            ),
            None => (false, false, None),
        };
        self.children.insert(
            session_id.to_owned(),
            ChildRun {
                parent_tool_call_id: parent_tool_call_id.clone(),
                title: title.clone(),
                prompt: prompt.clone(),
                ended: false,
                completed: false,
                tool_finished,
                background,
                result_preview,
            },
        );
        StartedChild {
            subagent_id: session_id.to_owned(),
            parent_tool_call_id,
            title,
            prompt,
        }
    }

    fn is_child(&self, session_id: &str) -> bool {
        self.children.contains_key(session_id)
    }

    /// Whether a child session may still raise a new approval.
    fn accepts_approval(&self, session_id: &str) -> bool {
        self.children
            .get(session_id)
            .is_some_and(|run| !run.ended && !run.completed)
    }

    /// Whether child items may still be published for a session.
    fn accepts_items(&self, session_id: &str) -> bool {
        self.children
            .get(session_id)
            .is_some_and(|run| !run.completed)
    }

    /// Whether a child session still accepts a steer prompt or cancel interrupt.
    fn accepts_control(&self, session_id: &str) -> bool {
        self.children
            .get(session_id)
            .is_some_and(|run| !run.ended && !run.completed)
    }

    fn mark_ended(&mut self, session_id: &str) {
        if let Some(run) = self.children.get_mut(session_id) {
            run.ended = true;
        }
    }

    /// Returns a child to the live state when its session starts another execution.
    ///
    /// A provider-native child session can be reused by a follow-up launch after it went idle.
    /// Reopening a completed (or ended) run reports its launch again so the parent stream sees the
    /// new round and starts with a clean tool-result state. A child's own first
    /// `session.execution.started` arrives after its launcher acknowledgement, so it must keep the
    /// background/tool-finished state that acknowledgement recorded instead of rebinding it to a
    /// blocking launcher.
    fn mark_started(&mut self, session_id: &str) -> Option<StartedChild> {
        let resumed = {
            let run = self.children.get_mut(session_id)?;
            let resumed = run.completed || run.ended;
            run.ended = false;
            run.completed = false;
            if resumed {
                run.tool_finished = false;
                run.background = false;
                run.result_preview = None;
            }
            resumed
        };
        if !resumed {
            return None;
        }
        if let Some(pending) = self.pending_tool_results.remove(session_id) {
            self.remove_launch(&pending.tool_call_id);
            self.tool_call_to_child
                .insert(pending.tool_call_id.clone(), session_id.to_owned());
            if let Some(run) = self.children.get_mut(session_id) {
                run.parent_tool_call_id = Some(pending.tool_call_id);
                run.tool_finished = true;
                run.background = pending.background;
                if !pending.background {
                    run.result_preview = pending.result_preview;
                }
            }
        }
        let run = self.children.get(session_id)?;
        Some(StartedChild {
            subagent_id: session_id.to_owned(),
            parent_tool_call_id: run.parent_tool_call_id.clone(),
            title: run.title.clone(),
            prompt: run.prompt.clone(),
        })
    }

    /// Whether any child session may still produce frames.
    fn any_live(&self) -> bool {
        self.children
            .values()
            .any(|run| !run.ended && !run.completed)
    }

    /// Identifiers of every child run that has not published its completion yet.
    fn live_child_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .children
            .iter()
            .filter(|(_, run)| !run.completed)
            .map(|(session_id, _)| session_id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Live child runs summarized for a wait event: total count plus sorted bounded references.
    fn live_wait_children(&self) -> (usize, Vec<String>) {
        let mut ids: Vec<String> = self
            .children
            .iter()
            .filter(|(_, run)| !run.ended && !run.completed)
            .map(|(session_id, _)| session_id.clone())
            .collect();
        let count = ids.len();
        ids.sort();
        ids.truncate(MAX_WAIT_REFERENCES);
        (count, ids)
    }

    /// Completes one child exactly once.
    ///
    /// A preview stored while the child was still running is used when the close itself carries
    /// none, so a background task result is not lost when the run is finally closed by the turn.
    fn finish(
        &mut self,
        session_id: &str,
        status: SubagentStatus,
        result_preview: Option<String>,
        error_code: Option<String>,
    ) -> Option<FinishedChild> {
        let run = self.children.get_mut(session_id)?;
        if run.completed {
            return None;
        }
        run.completed = true;
        run.ended = true;
        let finished = FinishedChild {
            subagent_id: session_id.to_owned(),
            status,
            result_preview: result_preview.or_else(|| run.result_preview.take()),
            error_code,
        };
        // A finished child no longer needs an unmatched launch or stale tool names; completed runs
        // remain briefly so a follow-up round can reopen the same provider session, but the number
        // kept is bounded.
        let parent_tool_call_id = run.parent_tool_call_id.clone();
        if let Some(tool_call_id) = parent_tool_call_id {
            self.launches
                .retain(|launch| launch.tool_call_id != tool_call_id);
        }
        let mut completed: Vec<String> = self
            .children
            .iter()
            .filter(|(_, run)| run.completed)
            .map(|(id, _)| id.clone())
            .collect();
        while completed.len() > MAX_RETAINED_FINISHED_CHILDREN {
            let victim = completed.remove(0);
            self.children.remove(&victim);
        }
        Some(finished)
    }

    /// Applies one launcher tool completion to its child run.
    ///
    /// A background launcher returns while its child is still running, so the call only records
    /// that the launch finished in the background and never stores its acknowledgement text as a
    /// result preview; the run closes at the child's own terminal. A blocking launcher reports the
    /// child's final result, so it stores the preview until the child terminal lets this call close
    /// the run. The child is resolved by explicit `metadata.sessionID` first, then by a recorded
    /// follow-up mapping, and only then by the parent tool call link. A result that arrives before
    /// its child exists (or while a completed child waits for a follow-up round) is remembered so
    /// the later `session.created` or `mark_started` consumes it.
    ///
    /// When an exact child identity corrects a wrong FIFO pairing, the returned `calibrated` start
    /// event lets the parent stream persist the corrected tool call before the child finishes.
    /// A failed follow-up call never closes the previous round: the provider rejected the new
    /// launch before it ran, so the child's own terminal remains authoritative.
    fn finish_for_tool(
        &mut self,
        tool_call_id: &str,
        child_session_id: Option<&str>,
        failed: bool,
        background: bool,
        result_preview: Option<String>,
    ) -> ToolResultOutcome {
        let Some(session_id) = (if let Some(session_id) = child_session_id {
            Some(session_id.to_owned())
        } else if let Some(session_id) = self.tool_call_to_child.get(tool_call_id).cloned() {
            Some(session_id)
        } else {
            self.children
                .iter()
                .find(|(_, run)| {
                    run.parent_tool_call_id.as_deref() == Some(tool_call_id) && !run.completed
                })
                .map(|(session_id, _)| session_id.clone())
        }) else {
            return ToolResultOutcome {
                finished: None,
                calibrated: None,
            };
        };
        self.remove_launch(tool_call_id);
        self.tool_call_to_child
            .insert(tool_call_id.to_owned(), session_id.clone());
        if failed && self.follow_up_calls.contains(tool_call_id) {
            return ToolResultOutcome {
                finished: None,
                calibrated: None,
            };
        }
        let active = self
            .children
            .get(&session_id)
            .is_some_and(|run| !run.completed);
        if !active {
            self.pending_tool_results.insert(
                session_id.clone(),
                PendingToolResult {
                    tool_call_id: tool_call_id.to_owned(),
                    background,
                    result_preview,
                },
            );
            if let Some(run) = self.children.get_mut(&session_id) {
                run.parent_tool_call_id = Some(tool_call_id.to_owned());
            }
            return ToolResultOutcome {
                finished: None,
                calibrated: None,
            };
        }
        let mut calibrated = None;
        let ended = {
            let Some(run) = self.children.get_mut(&session_id) else {
                return ToolResultOutcome {
                    finished: None,
                    calibrated: None,
                };
            };
            let previous = run.parent_tool_call_id.clone();
            run.parent_tool_call_id = Some(tool_call_id.to_owned());
            run.tool_finished = true;
            if background {
                run.background = true;
            } else if result_preview.is_some() {
                run.result_preview = result_preview.clone();
            }
            if previous.as_deref() != Some(tool_call_id) && !run.completed {
                calibrated = Some(StartedChild {
                    subagent_id: session_id.clone(),
                    parent_tool_call_id: Some(tool_call_id.to_owned()),
                    title: run.title.clone(),
                    prompt: run.prompt.clone(),
                });
            }
            run.ended
        };
        let finished = if ended {
            let status = if failed {
                SubagentStatus::Failed
            } else {
                SubagentStatus::Completed
            };
            self.finish(&session_id, status, None, None)
        } else {
            None
        };
        ToolResultOutcome {
            finished,
            calibrated,
        }
    }

    /// Completes an ended child whose launching tool call can no longer close it.
    ///
    /// A failed or cancelled terminal always completes at once. A completed terminal closes at
    /// once when the launcher already finished, was a background acknowledgement, or has no linked
    /// call at all; only an explicitly linked blocking launcher waits for its tool result so the
    /// final preview and a tool-level failure correction are preserved.
    fn finish_ended(
        &mut self,
        session_id: &str,
        status: SubagentStatus,
        result_preview: Option<String>,
        error_code: Option<String>,
    ) -> Option<FinishedChild> {
        if status == SubagentStatus::Completed {
            let run = self.children.get(session_id)?;
            if !run.tool_finished && !run.background && run.parent_tool_call_id.is_some() {
                return None;
            }
        }
        self.finish(session_id, status, result_preview, error_code)
    }

    /// Completes every still-open child with one terminal status.
    fn finish_open(&mut self, status: SubagentStatus) -> Vec<FinishedChild> {
        let ids: Vec<String> = self
            .children
            .iter()
            .filter(|(_, run)| !run.completed)
            .map(|(session_id, _)| session_id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|session_id| self.finish(&session_id, status, None, None))
            .collect()
    }
}

/// Outcome of the detached post-turn watcher loop.
enum WatchOutcome {
    /// No provider wake arrived within the grace window, or the stream closed.
    Done,
    /// A wake execution was attached to a new host turn.
    Attached {
        buffered: VecDeque<String>,
        overflowed: bool,
    },
}

/// New turn runtime handed to the detached reader when the host attaches a wake turn.
struct WakeAttachRequest {
    runtime: Arc<TurnRuntime>,
    tx: mpsc::Sender<NormalizedAgentEvent>,
}

/// One provider wake execution waiting for a host turn to attach by wake key.
struct PendingWakeSlot {
    session_id: String,
    source_runtime: Weak<TurnRuntime>,
    attach_tx: oneshot::Sender<WakeAttachRequest>,
}

/// Adapter-level tracking of one provider background job, retained beyond turn pruning so a later
/// cancel still finds its endpoint and owning runtime.
struct JobTracking {
    endpoint: Arc<ServerEndpoint>,
    session_id: String,
    owner_turn_id: String,
    runtime: Weak<TurnRuntime>,
    /// Whether the provider last reported the job running.
    live: bool,
}

#[derive(Default)]
struct StepClock {
    started_at: Option<u64>,
    streamed_at: Option<u64>,
}

/// Per-turn state shared by the stream reader and the public adapter calls.
struct TurnRuntime {
    turn_id: String,
    endpoint: Arc<ServerEndpoint>,
    session: Option<String>,
    monitor: Arc<ActivityMonitor>,
    /// Assistant text already delivered as deltas, used to suppress the recovered prefix.
    streamed_text: Mutex<String>,
    /// Token accounting of the last completion frame seen on the stream.
    last_usage: Mutex<Option<TurnUsage>>,
    /// Cumulative session usage before this turn started, so session-level frames become per-turn
    /// deltas instead of cumulative totals.
    usage_baseline: Mutex<TurnUsage>,
    /// Latest cumulative session usage shared across turns of this adapter.
    session_usages: Arc<Mutex<HashMap<String, TurnUsage>>>,
    /// Per-turn usage accumulated from durable `session.step.ended` frames.
    step_usage: Mutex<Option<TurnUsage>>,
    /// Timing of the parent model step currently running, taken from step lifecycle frames.
    step_clock: Mutex<StepClock>,
    /// Ordered fields of each structured form observed for this turn, keyed by form id.
    form_fields: Mutex<HashMap<String, Vec<protocol::FormField>>>,
    /// Child sessions and their launching tool calls.
    subagents: Mutex<SubagentTracker>,
    /// Background jobs of this session that will wake it with their result when they finish.
    jobs: Mutex<HashSet<String>>,
    /// Adapter-level background job registry shared with every turn runtime.
    job_registry: Arc<Mutex<HashMap<String, JobTracking>>>,
    /// Wakes a detached job watcher when the live job set changes (for example after a cancel).
    job_wake: Notify,
    /// Whether this turn's terminal `TurnCompleted` was already published.
    completed: AtomicBool,
    /// Wakes the stream reader when another task publishes this turn's `TurnCompleted`.
    completion_notify: Notify,
    /// Provider session that owns each pending approval, keyed by request id.
    approval_sessions: Mutex<HashMap<String, String>>,
    /// Handle that stops the stream reader once the turn is cancelled.
    abort: Mutex<Option<AbortHandle>>,
    /// HTTP client used by turn-end reads, including the wake grace.
    client: reqwest::Client,
    /// The parent's execution reported success while a child session was live.
    parent_idle: AtomicBool,
    /// Bumped whenever the deferred completion is disarmed, so a stale grace task does nothing.
    wake_generation: AtomicU64,
    /// Abort handle of the pending wake grace task, if one is armed.
    wake_grace: Mutex<Option<AbortHandle>>,
    /// Whether a terminal event was already claimed, so parent success and the grace never race.
    completion_claimed: AtomicBool,
    /// When this turn last saw a frame of its own parent or of one of its child sessions.
    last_own_frame: Mutex<Instant>,
    /// Absolute deadline budget of one live-child wait.
    wait_timeout: Duration,
    /// Monotonic counter naming each wait this turn starts.
    wait_serial: AtomicU64,
    /// Adapter-level pending provider wakes keyed by wake key, retained across turn pruning.
    wake_pending: Arc<Mutex<HashMap<String, PendingWakeSlot>>>,
    /// Monotonic counter naming provider wakes created by this adapter.
    wake_serial: Arc<AtomicU64>,
    /// Active live-child wait of this turn, if the parent is idle waiting for its children.
    wait: Mutex<Option<ActiveWait>>,
    /// Model selected for this turn, matching the qualified `<providerID>/<modelID>` catalog id.
    model: String,
    /// Dedicated managed server owned by a lightweight turn, terminated when the runtime closes
    /// or drops; `None` for real turns that share the adapter server.
    owned_server: Mutex<Option<Arc<ManagedServer>>>,
    /// Adapter-level model context windows, keyed by `<providerID>/<modelID>`.
    context_windows: Arc<Mutex<HashMap<String, u64>>>,
}

impl TurnRuntime {
    fn record_streamed(&self, text: &str) {
        let mut streamed = self.streamed_text.lock_or_recover();
        let remaining = MAX_STREAMED_TEXT_BYTES.saturating_sub(streamed.len());
        if remaining == 0 {
            return;
        }
        if text.len() <= remaining {
            streamed.push_str(text);
            return;
        }
        let mut end = remaining;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        streamed.push_str(&text[..end]);
    }

    /// Consumes the streamed prefix once, so the recovered answer compares against it only once.
    fn streamed(&self) -> String {
        std::mem::take(&mut *self.streamed_text.lock_or_recover())
    }

    /// Releases the streamed prefix once the turn no longer needs it for reconciliation.
    fn clear_streamed(&self) {
        *self.streamed_text.lock_or_recover() = String::new();
    }

    fn record_usage(&self, usage: &Option<TurnUsage>) {
        *self.last_usage.lock_or_recover() = usage.clone();
    }

    /// Context-window limit of this turn's selected model, when the catalog reported one.
    fn context_window(&self) -> Option<u64> {
        self.context_windows
            .lock_or_recover()
            .get(&self.model)
            .copied()
    }

    fn last_usage(&self) -> Option<TurnUsage> {
        self.last_usage.lock_or_recover().clone()
    }

    /// Adds one model step's usage to this turn's accumulated total.
    fn accumulate_step_usage(&self, usage: TurnUsage) {
        let mut total = self.step_usage.lock_or_recover();
        match total.as_mut() {
            Some(existing) => {
                existing.input_tokens = existing.input_tokens.saturating_add(usage.input_tokens);
                existing.output_tokens = existing.output_tokens.saturating_add(usage.output_tokens);
                existing.total_tokens = existing.total_tokens.saturating_add(usage.total_tokens);
                existing.generation_ms = match (existing.generation_ms, usage.generation_ms) {
                    (Some(left), Some(right)) => Some(left.saturating_add(right)),
                    (Some(left), None) => Some(left),
                    (None, Some(right)) => Some(right),
                    (None, None) => None,
                };
                existing.cost_usd = match (existing.cost_usd, usage.cost_usd) {
                    (Some(left), Some(right)) => Some(left + right),
                    (Some(left), None) => Some(left),
                    (None, Some(right)) => Some(right),
                    (None, None) => None,
                };
            }
            None => *total = Some(usage),
        }
    }

    fn step_started(&self, at: u64) {
        *self.step_clock.lock_or_recover() = StepClock {
            started_at: Some(at),
            streamed_at: None,
        };
    }

    fn step_streamed(&self, at: u64) {
        let mut clock = self.step_clock.lock_or_recover();
        if clock.started_at.is_some() {
            clock.streamed_at = Some(at);
        }
    }

    fn finish_step(&self, mut usage: TurnUsage, ended_at: Option<u64>) {
        let mut clock = self.step_clock.lock_or_recover();
        usage.generation_ms = match (clock.started_at, clock.streamed_at.or(ended_at)) {
            (Some(started), Some(ended)) if ended >= started => Some(ended - started),
            _ => None,
        };
        *clock = StepClock::default();
        drop(clock);
        self.accumulate_step_usage(usage);
    }

    /// Usage reported for this turn: durable step totals first, then the ephemeral session delta.
    fn turn_usage(&self) -> Option<TurnUsage> {
        self.step_usage
            .lock_or_recover()
            .clone()
            .or_else(|| self.last_usage())
    }

    fn record_session_usage(&self, session_id: &str, cumulative: TurnUsage) {
        self.session_usages
            .lock_or_recover()
            .insert(session_id.to_owned(), cumulative);
    }

    /// Converts a cumulative session usage frame into the delta generated by this turn, resetting
    /// the baseline when the server counter restarted below it.
    fn turn_usage_delta(&self, cumulative: &TurnUsage) -> TurnUsage {
        let mut baseline = self.usage_baseline.lock_or_recover();
        if cumulative.total_tokens < baseline.total_tokens {
            *baseline = TurnUsage::default();
        }
        usage_delta(cumulative, &baseline)
    }

    /// Records the ordered fields of a form so its reply can map answers back to them.
    fn record_form(&self, form_id: &str, fields: Vec<protocol::FormField>) {
        self.form_fields
            .lock_or_recover()
            .insert(form_id.to_owned(), fields);
    }

    /// Returns the recorded fields of one form, empty when it was never observed.
    fn form_fields(&self, form_id: &str) -> Vec<protocol::FormField> {
        self.form_fields
            .lock_or_recover()
            .get(form_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Runs one action against the turn's child-session bookkeeping.
    fn subagents<T>(&self, action: impl FnOnce(&mut SubagentTracker) -> T) -> T {
        let mut tracker = self.subagents.lock_or_recover();
        action(&mut tracker)
    }

    /// Records one background job status change of this session.
    fn record_job(&self, job_id: &str, running: bool) {
        let mut jobs = self.jobs.lock_or_recover();
        if running {
            jobs.insert(job_id.to_owned());
        } else {
            jobs.remove(job_id);
        }
        if !running {
            drop(jobs);
            self.job_wake.notify_one();
        }
    }

    /// Whether a background job that will wake this session with its result is still running.
    fn has_live_jobs(&self) -> bool {
        !self.jobs.lock_or_recover().is_empty()
    }

    /// Marks that this turn's single terminal event (`TurnCompleted` or failure) was published and
    /// wakes its reader so it stops reading turn frames and may keep a detached job watcher alive.
    fn mark_completed(&self) {
        self.completed.store(true, Ordering::SeqCst);
        self.completion_notify.notify_one();
    }

    /// Whether this turn's terminal event was already published.
    fn is_completed(&self) -> bool {
        self.completed.load(Ordering::SeqCst)
    }

    /// Binds a raised approval to the provider session that owns it.
    fn record_approval_session(&self, request_id: &str, session: &str) {
        self.approval_sessions
            .lock_or_recover()
            .insert(request_id.to_owned(), session.to_owned());
    }

    /// Returns the provider session bound to one raised approval, without consuming it.
    fn approval_session(&self, request_id: &str) -> Option<String> {
        self.approval_sessions
            .lock_or_recover()
            .get(request_id)
            .cloned()
    }

    /// Consumes the provider session bound to one raised approval.
    fn take_approval_session(&self, request_id: &str) -> Option<String> {
        self.approval_sessions.lock_or_recover().remove(request_id)
    }

    /// Marks that the parent's execution finished while a child session or job was still live.
    fn enter_parent_idle(&self) {
        self.parent_idle.store(true, Ordering::SeqCst);
    }

    /// Whether the parent's execution finished and the turn is still waiting on children or a wake.
    fn parent_is_idle(&self) -> bool {
        self.parent_idle.load(Ordering::SeqCst)
    }

    /// Clears the idle wait and invalidates any grace task armed for the previous idle period.
    fn resume_parent(&self) {
        self.parent_idle.store(false, Ordering::SeqCst);
        self.disarm_wake_grace();
    }

    /// Invalidates the pending grace task, if any, so it can never complete a progressed turn.
    fn disarm_wake_grace(&self) {
        self.wake_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(handle) = self.wake_grace.lock_or_recover().take() {
            handle.abort();
        }
    }

    /// Claims the turn's single terminal event; `false` when another path already claimed it.
    fn claim_completion(&self) -> bool {
        !self.completion_claimed.swap(true, Ordering::SeqCst)
    }

    /// Records that a frame owned by this turn (its parent or a child session) was seen.
    fn touch_own(&self) {
        *self.last_own_frame.lock_or_recover() = Instant::now();
    }

    /// Time since the last frame of this turn, ignoring foreign sessions on the shared stream.
    fn own_idle_for(&self) -> Duration {
        self.last_own_frame.lock_or_recover().elapsed()
    }

    /// Synchronizes the live-child wait lease and wait events with current child liveness.
    ///
    /// While the parent is idle with at least one live child session the turn holds a bounded wait
    /// lease and publishes `WaitStarted` once; a changed child set publishes `WaitUpdated` without
    /// resetting the original deadline. When the wait no longer holds the active wait ends with
    /// `ended` and its lease is released.
    async fn sync_wait(&self, tx: &mpsc::Sender<NormalizedAgentEvent>, ended: WaitOutcome) {
        let (count, references) = self.subagents(|tracker| tracker.live_wait_children());
        if !self.parent_is_idle() || count == 0 {
            self.end_wait(ended, tx).await;
            return;
        }
        let summary = format!("Waiting for {count} subagent(s)");
        let mut lease = None;
        let event = {
            let mut active = self.wait.lock_or_recover();
            match active.as_mut() {
                Some(wait) => {
                    if wait.summary == summary && wait.references == references {
                        return;
                    }
                    wait.summary = summary.clone();
                    wait.references = references.clone();
                    NormalizedAgentEvent::WaitUpdated {
                        wait_id: wait.wait_id.clone(),
                        kind: wait.kind,
                        summary,
                        references,
                        deadline_at: wait.deadline_at,
                    }
                }
                None => {
                    let serial = self.wait_serial.fetch_add(1, Ordering::SeqCst) + 1;
                    let wait_id = format!("{}:wait:{serial}", self.turn_id);
                    let deadline = Instant::now() + self.wait_timeout;
                    let deadline_at = epoch_ms_after(self.wait_timeout);
                    let wait = ActiveWait {
                        wait_id,
                        kind: TurnWaitKind::Subagent,
                        summary: summary.clone(),
                        references: references.clone(),
                        deadline_at,
                    };
                    let event = NormalizedAgentEvent::WaitStarted {
                        wait_id: wait.wait_id.clone(),
                        kind: wait.kind,
                        summary: wait.summary.clone(),
                        references: wait.references.clone(),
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
        let _ = tx.send(event).await;
    }

    /// Ends the active wait, releases its watchdog lease and publishes `WaitEnded`.
    async fn end_wait(&self, outcome: WaitOutcome, tx: &mpsc::Sender<NormalizedAgentEvent>) {
        let active = self.wait.lock_or_recover().take();
        if let Some(wait) = active {
            self.monitor.set_wait_lease(None);
            let _ = tx
                .send(NormalizedAgentEvent::WaitEnded {
                    wait_id: wait.wait_id,
                    outcome,
                })
                .await;
        }
    }

    /// Arms one grace task that completes the turn if the idle parent is never woken.
    ///
    /// The task only acts while its generation is still current and the parent is still idle with
    /// no live child session, so a wake run or a resumed child always wins over the grace window.
    fn arm_wake_grace(self: &Arc<Self>, tx: &mpsc::Sender<NormalizedAgentEvent>) {
        if !self.parent_is_idle() || self.subagents(|tracker| tracker.any_live()) {
            return;
        }
        let generation = self.wake_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let handle = tokio::spawn({
            let runtime = Arc::clone(self);
            let tx = tx.clone();
            async move {
                loop {
                    tokio::time::sleep(TURN_WAKE_GRACE).await;
                    if runtime.wake_generation.load(Ordering::SeqCst) != generation
                        || !runtime.parent_is_idle()
                        || runtime.subagents(|tracker| tracker.any_live())
                        || runtime.monitor.is_finished()
                        || runtime.monitor.is_cancelled()
                    {
                        return;
                    }
                    // A wake run that is already streaming must not be cut off: the turn only
                    // completes after a full grace window of continuous silence. Only this turn's
                    // own frames reset the window; foreign sessions share the event stream.
                    if runtime.own_idle_for() < TURN_WAKE_GRACE {
                        continue;
                    }
                    let Some(session_id) = runtime.session.clone() else {
                        return;
                    };
                    if !runtime.claim_completion() {
                        return;
                    }
                    publish_turn_completed(&runtime, &session_id, &tx).await;
                    return;
                }
            }
        });
        let previous = self
            .wake_grace
            .lock_or_recover()
            .replace(handle.abort_handle());
        if let Some(previous) = previous {
            previous.abort();
        }
    }
}

/// Converts one cumulative session usage total into the delta generated by the current turn.
fn usage_delta(cumulative: &TurnUsage, baseline: &TurnUsage) -> TurnUsage {
    let cost_usd = match (cumulative.cost_usd, baseline.cost_usd) {
        (Some(total), Some(base)) if total.is_finite() && base.is_finite() => {
            Some((total - base).max(0.0))
        }
        (Some(total), _) => Some(total),
        (None, _) => None,
    };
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
        cost_usd,
        generation_ms: None,
    }
}

/// One tracked turn with its last access for LRU eviction.
struct TurnEntry {
    runtime: Arc<TurnRuntime>,
    last_used: Instant,
}

/// Live turns of one adapter instance, keyed by Braid turn id.
#[derive(Default)]
struct TurnTable {
    turns: Mutex<HashMap<String, TurnEntry>>,
}

impl TurnTable {
    fn insert(&self, turn_id: String, runtime: Arc<TurnRuntime>) {
        let mut turns = self.turns.lock_or_recover();
        Self::prune_locked(&mut turns);
        if turns.len() >= MAX_TRACKED_TURNS {
            Self::evict_one(&mut turns, Some(turn_id.as_str()));
        }
        turns.insert(
            turn_id,
            TurnEntry {
                runtime,
                last_used: Instant::now(),
            },
        );
        Self::prune_locked(&mut turns);
    }

    fn get(&self, turn_id: &str) -> Option<Arc<TurnRuntime>> {
        let mut turns = self.turns.lock_or_recover();
        Self::prune_locked(&mut turns);
        let entry = turns.get_mut(turn_id)?;
        entry.last_used = Instant::now();
        Some(Arc::clone(&entry.runtime))
    }

    fn remove(&self, turn_id: &str) -> Option<Arc<TurnRuntime>> {
        self.turns
            .lock_or_recover()
            .remove(turn_id)
            .map(|entry| entry.runtime)
    }

    fn clear(&self) {
        self.turns.lock_or_recover().clear();
    }

    /// Drops completed turns past their grace window and enforces the hard capacity cap.
    fn prune_locked(turns: &mut HashMap<String, TurnEntry>) {
        turns.retain(|_, entry| match entry.runtime.monitor.finished_at() {
            Some(finished_at) => finished_at.elapsed() < COMPLETED_TURN_GRACE,
            None => true,
        });
        while turns.len() > MAX_TRACKED_TURNS {
            if !Self::evict_one(turns, None) {
                break;
            }
        }
    }

    /// Evicts one entry, preferring completed turns and then the least recently used one.
    fn evict_one(turns: &mut HashMap<String, TurnEntry>, keep: Option<&str>) -> bool {
        let victim = turns
            .iter()
            .filter(|(id, _)| Some(id.as_str()) != keep)
            .min_by_key(|(_, entry)| {
                let finished = entry.runtime.monitor.is_finished();
                (!finished, entry.last_used)
            })
            .map(|(id, _)| id.clone());
        victim.is_some_and(|id| turns.remove(&id).is_some())
    }

    /// Whether every tracked turn has finished and exhausted its idle budget.
    ///
    /// An empty table is idle: no turn holds the shared server open, so the reaper may stop it.
    fn all_idle(&self, idle: Duration) -> bool {
        self.turns
            .lock_or_recover()
            .values()
            .all(|entry| entry.runtime.monitor.idle_wait(idle) == Some(Duration::ZERO))
    }

    /// Whether any tracked turn is still live (not finished or cancelled).
    fn has_live_turns(&self) -> bool {
        let mut turns = self.turns.lock_or_recover();
        Self::prune_locked(&mut turns);
        turns
            .values()
            .any(|entry| !entry.runtime.monitor.is_finished())
    }

    /// Whether one tracked turn of `session` is still live.
    fn has_live_turn_for_session(&self, session: &str) -> bool {
        let mut turns = self.turns.lock_or_recover();
        Self::prune_locked(&mut turns);
        turns.values().any(|entry| {
            !entry.runtime.monitor.is_finished()
                && entry.runtime.session.as_deref() == Some(session)
        })
    }

    /// Removes and returns the turns bound to one provider session.
    fn take_session(&self, session: &str) -> Vec<Arc<TurnRuntime>> {
        let mut turns = self.turns.lock_or_recover();
        let ids: Vec<String> = turns
            .iter()
            .filter(|(_, entry)| entry.runtime.session.as_deref() == Some(session))
            .map(|(turn_id, _)| turn_id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|turn_id| turns.remove(&turn_id).map(|entry| entry.runtime))
            .collect()
    }
}

/// Last permission rules and model reference known to be applied to one OpenCode session.
#[derive(Clone, PartialEq)]
struct SessionSetup {
    permissions: Value,
    model: Option<Value>,
}

/// Drives an OpenCode v2 server over its HTTP and server-sent-event surface.
pub struct OpenCodeAdapter {
    attached_url: Option<String>,
    password: Option<String>,
    executable_program: Option<PathBuf>,
    client: reqwest::Client,
    managed: AsyncMutex<HashMap<String, Arc<ManagedServer>>>,
    /// Dedicated managed servers for restricted browser-only subagent turns, keyed by tab scope.
    managed_restricted: AsyncMutex<HashMap<String, Arc<ManagedServer>>>,
    watchdog: WatchdogTimeouts,
    turns: Arc<TurnTable>,
    /// Provider background jobs tracked across turns, keyed by job id.
    jobs: Arc<Mutex<HashMap<String, JobTracking>>>,
    /// Provider wake executions awaiting a host turn attachment, keyed by wake key.
    wake_pending: Arc<Mutex<HashMap<String, PendingWakeSlot>>>,
    /// Monotonic counter naming provider wakes created by this adapter.
    wake_serial: Arc<AtomicU64>,
    /// Sessions whose previous turn received an interrupt whose asynchronous terminal frame may
    /// still arrive after the next turn subscribes to the shared event stream.
    pending_interrupts: Arc<Mutex<HashSet<String>>>,
    /// Permission model state already applied per session, so unchanged turns skip both HTTP
    /// updates on the pre-prompt critical path.
    session_setups: Mutex<HashMap<String, SessionSetup>>,
    /// Latest cumulative OpenCode session usage reported per session, so each turn reports only
    /// the tokens it generated itself.
    session_usages: Arc<Mutex<HashMap<String, TurnUsage>>>,
    /// Model context windows read from the catalog, keyed by `<providerID>/<modelID>`.
    context_windows: Arc<Mutex<HashMap<String, u64>>>,
    /// Idle budget after which a managed server with no active turn is reaped.
    idle_reap: Duration,
    /// Time a managed server was last spawned or reused, so a fresh sink is never reaped at once.
    last_used: Mutex<Instant>,
    /// Home directory whose user-scoped skills and commands a prompt may name.
    extension_home: Option<PathBuf>,
    /// MCP fan-out the managed server may start from the user's own config.
    mcp_policy: OpenCodeMcpPolicy,
    /// Optional directory where managed `opencode serve` PID records are persisted for orphan cleanup.
    managed_registry_dir: Option<PathBuf>,
    /// Generation bumped whenever a managed server finishes spawning and becomes reachable.
    managed_ready_tx: watch::Sender<u64>,
    /// Proxy environment overlaid on every managed OpenCode child.
    proxy_env: braid_core::proxy::ProxyEnv,
    /// Absolute deadline budget of one live-child background wait.
    background_wait_timeout: Duration,
}

impl Default for OpenCodeAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenCodeAdapter {
    /// Configures an adapter from `OPENCODE_SERVER_URL` and the `opencode` found on `PATH`.
    pub fn new() -> Self {
        Self {
            attached_url: std::env::var(ATTACHED_URL_ENV)
                .ok()
                .map(|url| normalize_url(&url))
                .filter(|url| !url.is_empty()),
            password: std::env::var(PASSWORD_ENV)
                .ok()
                .filter(|password| !password.is_empty()),
            executable_program: executable::find_executable("opencode"),
            client: reqwest::Client::new(),
            managed: AsyncMutex::new(HashMap::new()),
            managed_restricted: AsyncMutex::new(HashMap::new()),
            watchdog: WatchdogTimeouts::default(),
            turns: Arc::new(TurnTable::default()),
            jobs: Arc::new(Mutex::new(HashMap::new())),
            wake_pending: Arc::new(Mutex::new(HashMap::new())),
            wake_serial: Arc::new(AtomicU64::new(0)),
            pending_interrupts: Arc::new(Mutex::new(HashSet::new())),
            session_setups: Mutex::new(HashMap::new()),
            session_usages: Arc::new(Mutex::new(HashMap::new())),
            context_windows: Arc::new(Mutex::new(HashMap::new())),
            idle_reap: process::DEFAULT_IDLE_REAP,
            last_used: Mutex::new(Instant::now()),
            extension_home: braid_core::storage::default_home_directory(),
            mcp_policy: OpenCodeMcpPolicy::default(),
            managed_registry_dir: None,
            managed_ready_tx: watch::channel(0).0,
            proxy_env: braid_core::proxy::ProxyEnv::default(),
            background_wait_timeout: DEFAULT_BACKGROUND_WAIT_TIMEOUT,
        }
    }

    /// Routes this adapter's HTTP client and managed server through the host proxy relay.
    pub fn with_proxy(mut self, proxy: Arc<braid_core::proxy::ProxyRuntime>) -> Self {
        self.client = proxy
            .configure_reqwest(reqwest::Client::builder())
            .build()
            .expect("build OpenCode HTTP client");
        self.proxy_env = proxy.proxy_env();
        self
    }

    /// Overrides the home directory scanned for user-scoped skills and commands.
    pub fn with_extension_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.extension_home = Some(home.into());
        self
    }

    /// Sets which MCP servers a managed `opencode serve` may start from the user's config.
    pub fn with_mcp_policy(mut self, policy: OpenCodeMcpPolicy) -> Self {
        self.mcp_policy = policy;
        self
    }

    /// MCP fan-out policy the managed server is started with.
    pub fn mcp_policy(&self) -> OpenCodeMcpPolicy {
        self.mcp_policy
    }

    /// Persists managed `opencode serve` PID records under `dir` so a restarted host can reap
    /// orphans left behind after a crash or `SIGKILL`.
    pub fn with_managed_registry_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.managed_registry_dir = Some(dir.into());
        self
    }

    /// Sets the idle budget after which a managed server with no active turn is terminated.
    pub fn with_idle_reap_secs(mut self, timeout: Duration) -> Self {
        self.idle_reap = timeout;
        self
    }

    /// Overrides the per-turn silence budgets as `(streaming, reasoning, tool_running)`.
    ///
    /// The budgets guard the server-sent-event stream of one turn only; a timeout fails that turn
    /// and detaches its reader without stopping the shared attached or managed server.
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

    /// Sets the absolute deadline budget of one live-child background wait.
    ///
    /// The wait holds the silence budgets suspended until this deadline; expiry fails the turn with
    /// `background_wait_timeout`.
    pub fn with_background_wait_timeout(mut self, timeout: Duration) -> Self {
        self.background_wait_timeout = timeout;
        self
    }

    /// Attaches to a server the operator already runs, keeping any configured password.
    pub fn with_server_url(mut self, url: impl Into<String>) -> Self {
        self.attached_url = Some(normalize_url(&url.into()));
        self
    }

    /// Subscribes to managed-server readiness notifications.
    ///
    /// The value is a generation counter bumped after `managed_endpoint` spawns a fresh child, so
    /// the host can re-discover the catalog once that server can answer `/api/model`.
    pub fn watch_managed_ready(&self) -> watch::Receiver<u64> {
        self.managed_ready_tx.subscribe()
    }

    /// Marks a newly spawned managed server as ready for catalog discovery.
    fn notify_managed_ready(&self) {
        self.managed_ready_tx
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }

    /// Sets the Basic password of the server this adapter talks to.
    pub fn with_password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    /// Selects a managed server started from `program` instead of an attached one.
    pub fn with_executable(mut self, program: impl Into<PathBuf>) -> Self {
        self.executable_program = Some(program.into());
        self.attached_url = None;
        self
    }

    /// Builds the browser MCP binding for one turn context.
    fn browser_binding(&self, ctx: Option<&TurnContext>) -> BrowserMcpBinding {
        let mut binding = BrowserMcpBinding {
            provider: "opencode".to_owned(),
            actor: "opencode".to_owned(),
            thread_id: ctx.map(|ctx| ctx.thread_id.clone()),
            turn_id: ctx.map(|ctx| ctx.turn_id.clone()),
            project_id: None,
            subagent_id: None,
            restricted_browser_only: false,
            session_ids: Vec::new(),
            agent_team_leaf: ctx.is_some_and(|ctx| ctx.agent_team_leaf),
            agent_team_run_id: ctx.and_then(|ctx| ctx.agent_team_run_id.clone()),
            agent_team_depth: ctx.map_or(0, |ctx| ctx.agent_team_depth),
            agent_team_can_delegate: ctx.is_some_and(|ctx| ctx.agent_team_can_delegate),
            agent_team_max_child_depth: ctx.map_or(0, |ctx| ctx.agent_team_max_child_depth),
        };
        if let Some(ctx) = ctx {
            browser_mcp::apply_env_restrictions(&mut binding, &ctx.env);
        }
        binding
    }

    /// Resolves the binding's restriction flag together with its scoped browser access.
    async fn browser_access_for_turn(
        &self,
        ctx: Option<&TurnContext>,
    ) -> (bool, Option<BrowserMcpAccess>) {
        // Lightweight generation never receives browser or agent-team MCP credentials.
        if ctx.is_some_and(|ctx| ctx.lightweight) {
            return (false, None);
        }
        let binding = self.browser_binding(ctx);
        let restricted = binding.restricted_browser_only;
        (restricted, browser_mcp::resolve_access(&binding).await)
    }

    /// Pool key of the managed server that serves one non-restricted, non-lightweight turn.
    ///
    /// A main session is isolated per thread so its controller token binds exactly that thread, an
    /// Agent Team leaf worker shares the leaf server, and any other run-scoped child is isolated by
    /// thread and run id.
    fn managed_server_key(&self, ctx: &TurnContext) -> String {
        let binding = self.browser_binding(Some(ctx));
        if binding.agent_team_leaf {
            LEAF_SERVER_KEY.to_owned()
        } else if let Some(run_id) = binding
            .agent_team_run_id
            .as_deref()
            .map(str::trim)
            .filter(|run_id| !run_id.is_empty())
        {
            format!("run:{}:{run_id}", ctx.thread_id)
        } else {
            format!("controller:{}", ctx.thread_id)
        }
    }

    /// Resolves the server this turn talks to, keeping restricted subagent turns isolated.
    ///
    /// A lightweight turn also returns the dedicated managed server it owns, when it had to start
    /// one, so the caller can retain and terminate it with the turn runtime.
    async fn endpoint(
        &self,
        ctx: &TurnContext,
    ) -> Result<(Arc<ServerEndpoint>, Option<Arc<ManagedServer>>), AdapterError> {
        let (restricted, access) = self.browser_access_for_turn(Some(ctx)).await;
        if restricted {
            if self.attached_url.is_some() {
                return Err(AdapterError::Unsupported(
                    "restricted browser subagent requires a managed OpenCode server".to_owned(),
                ));
            }
            let Some(access) = access else {
                return Err(AdapterError::Spawn(
                    "restricted browser subagent requires a valid single-session browser token"
                        .to_owned(),
                ));
            };
            return self
                .restricted_managed_endpoint(&ctx.cwd, &ctx.env, &access)
                .await
                .map(|endpoint| (endpoint, None));
        }
        if let Some(url) = &self.attached_url {
            return Ok((
                Arc::new(ServerEndpoint {
                    base_url: url.clone(),
                    password: self.password.clone(),
                }),
                None,
            ));
        }
        if ctx.lightweight {
            return self.lightweight_managed_endpoint(&ctx.cwd, &ctx.env).await;
        }
        let key = self.managed_server_key(ctx);
        self.managed_endpoint(&key, &ctx.cwd, &ctx.env, access.as_ref())
            .await
            .map(|endpoint| (endpoint, None))
    }

    /// Resolves the managed server for a lightweight turn without claiming a pool slot.
    ///
    /// An already running managed execution server is reused with browser access disabled;
    /// otherwise a dedicated server starts without browser access and is returned for the turn
    /// runtime to own, so lightweight generation never registers its own server in the pool.
    async fn lightweight_managed_endpoint(
        &self,
        cwd: &std::path::Path,
        env: &[(String, String)],
    ) -> Result<(Arc<ServerEndpoint>, Option<Arc<ManagedServer>>), AdapterError> {
        {
            let managed = self.managed.lock().await;
            if let Some(server) = managed
                .values()
                .filter(|server| !server.process.has_exited())
                .max_by_key(|server| *server.last_used.lock_or_recover())
            {
                server.touch();
                *self.last_used.lock_or_recover() = Instant::now();
                return Ok((server.endpoint.clone(), None));
            }
        }
        let server = self.spawn_managed(cwd, env, None).await?;
        Ok((server.endpoint.clone(), Some(server)))
    }

    /// Resolves the isolated managed server for a restricted browser-only subagent turn.
    async fn restricted_managed_endpoint(
        &self,
        cwd: &std::path::Path,
        env: &[(String, String)],
        access: &BrowserMcpAccess,
    ) -> Result<Arc<ServerEndpoint>, AdapterError> {
        let key = access.session_ids.join(",");
        let mut managed = self.managed_restricted.lock().await;
        if let Some(server) = managed.get(&key)
            && !server.process.has_exited()
        {
            return Ok(server.endpoint.clone());
        }
        if let Some(server) = managed.remove(&key) {
            server.process.terminate().await;
        }
        let server = self.spawn_managed(cwd, env, Some(access)).await?;
        let endpoint = server.endpoint.clone();
        managed.insert(key, server);
        Ok(endpoint)
    }

    /// Resolves one pooled managed server, starting or rebuilding it in `cwd` when needed.
    ///
    /// A server is reused only while its child is alive and its injected scoped browser token is
    /// not within the refresh margin of expiry. A stale or exited entry is terminated and rebuilt
    /// with the access freshly resolved for the current turn. The pool is bounded: the least
    /// recently used entry that no active turn, background job, or pending wake still occupies is
    /// terminated before a new server is inserted.
    async fn managed_endpoint(
        &self,
        key: &str,
        cwd: &std::path::Path,
        env: &[(String, String)],
        access: Option<&BrowserMcpAccess>,
    ) -> Result<Arc<ServerEndpoint>, AdapterError> {
        let mut managed = self.managed.lock().await;
        if let Some(server) = managed.get(key)
            && !server.needs_rebuild()
        {
            server.touch();
            *self.last_used.lock_or_recover() = Instant::now();
            return Ok(server.endpoint.clone());
        }
        if let Some(stale) = managed.remove(key) {
            stale.process.terminate().await;
        }
        let server = self.spawn_managed(cwd, env, access).await?;
        let endpoint = server.endpoint.clone();
        self.evict_managed_servers(&mut managed, key).await;
        managed.insert(key.to_owned(), server);
        *self.last_used.lock_or_recover() = Instant::now();
        self.notify_managed_ready();
        Ok(endpoint)
    }

    /// Terminates the least recently used unoccupied managed servers until the pool has room.
    async fn evict_managed_servers(
        &self,
        managed: &mut HashMap<String, Arc<ManagedServer>>,
        keep_key: &str,
    ) {
        while managed.len() >= MAX_MANAGED_SERVERS {
            let victim = managed
                .iter()
                .filter(|(key, _)| key.as_str() != keep_key)
                .filter(|(_, server)| !self.endpoint_in_use(&server.endpoint))
                .map(|(key, server)| (key.clone(), *server.last_used.lock_or_recover()))
                .min_by_key(|(_, last_used)| *last_used)
                .map(|(key, _)| key);
            let Some(victim) = victim else {
                break;
            };
            if let Some(server) = managed.remove(&victim) {
                server.process.terminate().await;
            }
        }
    }

    /// Whether an active turn, live background job, or pending wake still occupies `endpoint`.
    fn endpoint_in_use(&self, endpoint: &Arc<ServerEndpoint>) -> bool {
        {
            let turns = self.turns.turns.lock_or_recover();
            if turns.values().any(|entry| {
                !entry.runtime.monitor.is_finished()
                    && same_endpoint(&entry.runtime.endpoint, endpoint)
            }) {
                return true;
            }
        }
        {
            let jobs = self.jobs.lock_or_recover();
            if jobs
                .values()
                .any(|tracking| tracking.live && same_endpoint(&tracking.endpoint, endpoint))
            {
                return true;
            }
        }
        let wakes = self.wake_pending.lock_or_recover();
        wakes.values().any(|slot| {
            slot.source_runtime
                .upgrade()
                .is_some_and(|runtime| same_endpoint(&runtime.endpoint, endpoint))
        })
    }

    /// Resolves the server a catalog read talks to, without starting a managed child.
    ///
    /// Discovery happens before any turn exists, and a managed child started only to probe a model
    /// catalog would spend one full server start — including its MCP fan-out — before the first
    /// turn. It therefore queries a configured or already running server and otherwise reports that
    /// no server exists, so the caller keeps the fallback catalog and the first turn starts the
    /// server when it really runs work.
    async fn discovery_endpoint(&self) -> Option<Arc<ServerEndpoint>> {
        if let Some(url) = &self.attached_url {
            return Some(Arc::new(ServerEndpoint {
                base_url: url.clone(),
                password: self.password.clone(),
            }));
        }
        let managed = self.managed.lock().await;
        let server = managed
            .get(PROBE_SERVER_KEY)
            .filter(|server| !server.process.has_exited())
            .or_else(|| {
                managed
                    .values()
                    .filter(|server| !server.process.has_exited())
                    .max_by_key(|server| *server.last_used.lock_or_recover())
            })?;
        server.touch();
        *self.last_used.lock_or_recover() = Instant::now();
        Some(server.endpoint.clone())
    }

    /// Reads the enabled-provider snapshot once, after the catalog has settled.
    ///
    /// A freshly started server activates providers while it settles its catalog, so only a read made
    /// after settlement describes the providers the settled catalog belongs to. The provider route is
    /// optional: a missing, failing, unparseable or empty answer yields no snapshot so discovery keeps
    /// the stable catalog instead of filtering it. A provider read never turns discovery into an error.
    async fn settle_providers(
        &self,
        endpoint: &ServerEndpoint,
    ) -> Option<protocol::EnabledProviders> {
        let response = self
            .call(
                endpoint,
                reqwest::Method::GET,
                "/api/provider",
                None,
                "provider catalog",
            )
            .await
            .ok()?;
        protocol::enabled_providers(&response)
    }

    /// Polls the model catalog until two consecutive non-empty reads agree.
    ///
    /// A freshly started server answers `GET /api/model` with an empty catalog for a few seconds,
    /// and its first non-empty answer can still be a transient auto-detected set. A catalog is
    /// therefore accepted only once a non-empty read repeats the previous non-empty read; an empty
    /// read or a changed catalog keeps the poll going. The optional `GET /api/provider` snapshot is
    /// read only once that condition confirms settlement, so the settled catalog is filtered by the
    /// providers that are activated at the moment it settles: a catalog keeps only models of an
    /// enabled provider and, when that provider declares a model map, only the ids the map lists. An
    /// activation-only snapshot that would remove every row keeps the settled catalog unfiltered
    /// instead of replacing it with the neutral default. An HTTP or transport error still returns at
    /// once so the fallback stays fast. The caller bounds this poll with the catalog window; a sleep
    /// that outlives it is cancelled.
    async fn settle_catalog(
        &self,
        endpoint: &ServerEndpoint,
    ) -> Result<Vec<ModelDescriptor>, AdapterError> {
        let mut previous: Option<Value> = None;
        loop {
            let response = self
                .call(
                    endpoint,
                    reqwest::Method::GET,
                    "/api/model",
                    None,
                    "model catalog",
                )
                .await?;
            if protocol::catalog_has_rows(&response) {
                if previous.as_ref() == Some(&response) {
                    let providers = self.settle_providers(endpoint).await;
                    self.context_windows
                        .lock_or_recover()
                        .extend(protocol::catalog_context_windows(&response));
                    return Ok(protocol::catalog_models(&response, providers.as_ref()));
                }
                previous = Some(response);
            }
            tokio::time::sleep(CATALOG_RETRY_INTERVAL).await;
        }
    }

    /// Bounds one catalog settlement and falls back to the neutral descriptor on any failure.
    async fn settle_catalog_bounded(
        &self,
        endpoint: &ServerEndpoint,
        budget: Duration,
    ) -> Result<Vec<ModelDescriptor>, AdapterError> {
        let catalog = tokio::time::timeout(budget, self.settle_catalog(endpoint)).await;
        Ok(match catalog {
            Ok(Ok(models)) if !models.is_empty() => models,
            _ => vec![fallback_model()],
        })
    }

    /// Warms the model context windows from one catalog read when the turn's model is unknown.
    ///
    /// The host may start a turn without ever reading the catalog, so a missing window triggers one
    /// best-effort `GET /api/model` read; a failure leaves the window unknown instead of guessing.
    async fn ensure_context_window(&self, endpoint: &ServerEndpoint, model: &str) {
        if self.context_windows.lock_or_recover().contains_key(model) {
            return;
        }
        let Ok(response) = self
            .call(
                endpoint,
                reqwest::Method::GET,
                "/api/model",
                None,
                "model catalog",
            )
            .await
        else {
            return;
        };
        let windows = protocol::catalog_context_windows(&response);
        if !windows.is_empty() {
            self.context_windows.lock_or_recover().extend(windows);
        }
    }

    /// Starts `opencode serve` in `cwd` and waits until it announces its URL and password.
    async fn spawn_managed(
        &self,
        cwd: &std::path::Path,
        env: &[(String, String)],
        access: Option<&BrowserMcpAccess>,
    ) -> Result<Arc<ManagedServer>, AdapterError> {
        let program = self
            .executable_program
            .as_ref()
            .ok_or_else(|| AdapterError::Spawn("`opencode` was not found on PATH".to_owned()))?;
        let program = program.to_string_lossy().into_owned();
        let args: Vec<String> = MANAGED_ARGS.iter().map(|arg| (*arg).to_owned()).collect();
        let mut env = self.managed_env(env, access);
        // One shared server can serve several threads, so it must not inherit a single
        // thread's process tag; stopping one thread would otherwise attribute every sibling.
        env.retain(|(name, _)| name != braid_core::runtime::SESSION_PROCESS_TAG_ENV);
        let (process, io) = ManagedProcess::spawn(&program, &args, cwd, &env)?;
        // A freshly spawned server counts as just used before it announces, so a reaper that acquires
        // the managed lock while this spawn is still waiting cannot terminate it.
        *self.last_used.lock_or_recover() = Instant::now();
        process::spawn_stderr_drain(io.stderr, "opencode", None);
        let mut stdout = io.stdout;
        let mut url = None;
        let mut password = None;
        let announce = async {
            while url.is_none() || password.is_none() {
                let Some(line) = process::read_line(&mut stdout)
                    .await
                    .map_err(|error| AdapterError::Io(error.to_string()))?
                else {
                    return Err(AdapterError::Spawn(
                        "`opencode serve` exited before announcing its endpoint".to_owned(),
                    ));
                };
                if let Some(value) = line.strip_prefix("server listening on ") {
                    url = Some(normalize_url(value));
                }
                if let Some(value) = line.strip_prefix("server password ") {
                    password = Some(value.trim().to_owned());
                }
            }
            Ok(())
        };
        match tokio::time::timeout(CONNECT_TIMEOUT, announce).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                process.terminate().await;
                return Err(error);
            }
            Err(_) => {
                process.terminate().await;
                return Err(AdapterError::Spawn(
                    "`opencode serve` did not announce its endpoint in time".to_owned(),
                ));
            }
        }
        // A long-running server keeps writing to its pipes; drain stdout so it can never block on a
        // full pipe once the announcement has been read.
        tokio::spawn(
            async move { while let Ok(Some(_)) = process::read_line(&mut stdout).await {} },
        );
        let (Some(base_url), Some(password)) = (url, password) else {
            process.terminate().await;
            return Err(AdapterError::Spawn(
                "`opencode serve` did not announce its endpoint".to_owned(),
            ));
        };
        if let Some(dir) = self.managed_registry_dir.as_deref() {
            match process::register_managed_server(
                dir,
                process.pid(),
                process::OPENCODE_SERVE_COMMAND_MARKER,
            ) {
                Ok(path) => process.set_registry_file(path),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        pid = process.pid(),
                        dir = %dir.display(),
                        "writing managed opencode server PID record failed"
                    );
                }
            }
        }
        // A freshly spawned server counts as just used, so the reaper gives it a full idle window.
        *self.last_used.lock_or_recover() = Instant::now();
        Ok(Arc::new(ManagedServer {
            endpoint: Arc::new(ServerEndpoint {
                base_url,
                password: Some(password),
            }),
            process,
            _stdin: io.stdin,
            expires_at_ms: access.and_then(|access| access.expires_at_ms),
            last_used: Mutex::new(Instant::now()),
        }))
    }

    /// Environment the managed `opencode serve` starts with, including the inline config document.
    ///
    /// The user's config file is never modified: the MCP policy overrides, browser access and the
    /// intrinsic `experimental.todo` flag are expressed as one inline config document that OpenCode
    /// merges over that file. A document the host or the operator already carries in
    /// `OPENCODE_CONFIG_CONTENT` is the merge base, so keys it declared are preserved.
    fn managed_env(
        &self,
        env: &[(String, String)],
        access: Option<&BrowserMcpAccess>,
    ) -> Vec<(String, String)> {
        let mut env = env.to_vec();
        let existing = env
            .iter()
            .rev()
            .find(|(key, _)| key == mcp_policy::CONFIG_CONTENT_ENV)
            .map(|(_, value)| value.clone())
            .or_else(|| std::env::var(mcp_policy::CONFIG_CONTENT_ENV).ok());
        let config_path = self
            .extension_home
            .as_ref()
            .map(|home| home.join(mcp_policy::USER_CONFIG_RELATIVE_PATH));
        let base = mcp_policy::managed_config_content(
            self.mcp_policy,
            config_path.as_deref(),
            existing.as_deref(),
        );
        let content = if let Some(access) = access.filter(|access| access.restricted_browser_only) {
            browser_mcp::merge_opencode_subagent_config(Some(&base), access)
        } else {
            match (config_path.as_deref(), access) {
                (Some(path), Some(access)) => mcp_policy::browser_config_content(
                    self.mcp_policy,
                    path,
                    existing.as_deref(),
                    access,
                ),
                (_, Some(access)) => browser_mcp::merge_opencode_config(Some(&base), access),
                (_, None) => base,
            }
        };
        env.push((mcp_policy::CONFIG_CONTENT_ENV.to_owned(), content));
        self.proxy_env.extend_into(&mut env);
        env
    }

    /// Issues one authenticated request against the server.
    fn request(
        &self,
        endpoint: &ServerEndpoint,
        method: reqwest::Method,
        path: &str,
    ) -> reqwest::RequestBuilder {
        authorized(&self.client, endpoint, method, path)
    }

    /// Sends one request and decodes its JSON answer, treating an empty body as absent.
    async fn call(
        &self,
        endpoint: &ServerEndpoint,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        context: &str,
    ) -> Result<Value, AdapterError> {
        let mut request = self.request(endpoint, method, path);
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request
            .send()
            .await
            .map_err(|error| AdapterError::Io(format!("opencode {context}: {error}")))?;
        let response = ensure_success(response, context).await?;
        let text = response
            .text()
            .await
            .map_err(|error| AdapterError::Io(format!("opencode {context}: {error}")))?;
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text)
            .map_err(|error| AdapterError::Protocol(format!("opencode {context}: {error}")))
    }

    async fn create_session(
        &self,
        endpoint: &ServerEndpoint,
        ctx: &TurnContext,
        setup: &SessionSetup,
    ) -> Result<String, AdapterError> {
        let mut body = json!({
            "location": { "directory": ctx.cwd.to_string_lossy() },
            "permissions": setup.permissions,
        });
        if let Some(reference) = &setup.model {
            body["model"] = reference.clone();
        }
        let response = self
            .call(
                endpoint,
                reqwest::Method::POST,
                "/api/session",
                Some(&body),
                "create session",
            )
            .await?;
        let session_id = protocol::session_id_of(&response).ok_or_else(|| {
            AdapterError::Protocol("opencode session response has no id".to_owned())
        })?;
        self.record_session_setup(&session_id, setup.clone());
        Ok(session_id)
    }

    /// Applies the requested permission rules to an existing session.
    async fn update_permissions(
        &self,
        endpoint: &ServerEndpoint,
        session_id: &str,
        permissions: &Value,
    ) -> Result<(), AdapterError> {
        let path = format!("/api/session/{session_id}");
        self.call(
            endpoint,
            reqwest::Method::PATCH,
            &path,
            Some(&json!({ "permissions": permissions })),
            "update session permissions",
        )
        .await?;
        Ok(())
    }

    /// Applies a provider-qualified model selection to an existing session.
    async fn update_model(
        &self,
        endpoint: &ServerEndpoint,
        session_id: &str,
        reference: &Value,
    ) -> Result<(), AdapterError> {
        let path = format!("/api/session/{session_id}/model");
        self.call(
            endpoint,
            reqwest::Method::POST,
            &path,
            Some(&json!({ "model": reference })),
            "update session model",
        )
        .await?;
        Ok(())
    }

    fn desired_session_setup(ctx: &TurnContext) -> SessionSetup {
        SessionSetup {
            permissions: protocol::permission_rules(ctx.permission_mode),
            model: protocol::model_reference(&ctx.model, ctx.reasoning_effort.as_deref()),
        }
    }

    fn record_session_setup(&self, session_id: &str, setup: SessionSetup) {
        self.session_setups
            .lock_or_recover()
            .insert(session_id.to_owned(), setup);
    }

    fn forget_session_setup(&self, session_id: &str) {
        self.session_setups.lock_or_recover().remove(session_id);
    }

    /// Brings an existing session's permission and model state to the turn's request.
    ///
    /// A session whose state already matches skips both requests; when one or both changed, the
    /// changed requests run concurrently instead of serially before the prompt.
    async fn sync_session_setup(
        &self,
        endpoint: &ServerEndpoint,
        session_id: &str,
        desired: &SessionSetup,
    ) -> Result<(), AdapterError> {
        let cached = self
            .session_setups
            .lock_or_recover()
            .get(session_id)
            .cloned();
        if cached.as_ref() == Some(desired) {
            return Ok(());
        }
        let update_permissions = cached
            .as_ref()
            .is_none_or(|known| known.permissions != desired.permissions);
        let update_model = cached
            .as_ref()
            .is_none_or(|known| known.model != desired.model && desired.model.is_some());
        let outcome = match (update_permissions, update_model) {
            (true, true) => {
                let (permissions, model) = tokio::join!(
                    self.update_permissions(endpoint, session_id, &desired.permissions),
                    async {
                        match &desired.model {
                            Some(reference) => {
                                self.update_model(endpoint, session_id, reference).await
                            }
                            None => Ok(()),
                        }
                    },
                );
                permissions.and(model)
            }
            (true, false) => {
                self.update_permissions(endpoint, session_id, &desired.permissions)
                    .await
            }
            (false, true) => match &desired.model {
                Some(reference) => self.update_model(endpoint, session_id, reference).await,
                None => Ok(()),
            },
            (false, false) => Ok(()),
        };
        if outcome.is_err() {
            self.forget_session_setup(session_id);
            return outcome;
        }
        self.record_session_setup(session_id, desired.clone());
        Ok(())
    }

    fn mark_pending_interrupt(&self, session_id: &str) {
        self.pending_interrupts
            .lock_or_recover()
            .insert(session_id.to_owned());
    }

    fn take_pending_interrupt(&self, session_id: &str) -> bool {
        self.pending_interrupts.lock_or_recover().remove(session_id)
    }

    /// Posts the turn's message as the structured invocation OpenCode understands.
    ///
    /// A leading known command runs through `/command` and answers without an inbox item, while a
    /// plain prompt keeps its visible text and carries every known `@skill` token as a skill
    /// attachment. A token left as plain text would reach the model as prose instead of loading the
    /// skill or running the command it names.
    async fn send_message(
        &self,
        endpoint: &ServerEndpoint,
        session_id: &str,
        ctx: &TurnContext,
    ) -> Result<Option<String>, AdapterError> {
        let prompt_text = ctx.provider_user_text();
        let text = prompt_text.as_str();
        let catalog = self.extension_catalog(&ctx.cwd, text).await;
        let command = invocation::command(text, &catalog);
        let mut body = match &command {
            Some(invoked) => json!({
                "name": invoked.name,
                "text": invoked.arguments,
            }),
            None => json!({ "text": text }),
        };
        if !ctx.resolved_attachments.is_empty() {
            body["files"] = Value::Array(
                ctx.resolved_attachments
                    .iter()
                    .map(|attachment| {
                        json!({
                            "uri": protocol::file_uri(&attachment.path),
                            "name": &attachment.filename,
                        })
                    })
                    .collect(),
            );
        }
        if command.is_none() {
            let mentions = invocation::skill_mentions(text, &catalog);
            if !mentions.is_empty() {
                body["skills"] = Value::Array(
                    mentions
                        .iter()
                        .map(invocation::SkillMention::attachment)
                        .collect(),
                );
            }
            // OpenCode v2 rejects unknown prompt fields, so a new-session instruction joins the
            // ordinary prompt text only after command routing and skill mentions were resolved
            // from the original text, leaving every offset and the command payload unchanged. A
            // resumed session already carries the instruction in its conversation history, so it
            // is not repeated into the prompt.
            if ctx.provider_session_id.is_none()
                && let Some(instruction) = ctx
                    .session_instructions
                    .as_deref()
                    .filter(|instruction| !instruction.is_empty())
            {
                body["text"] = json!(format!("{text}\n\n{instruction}"));
            }
        }
        let (path, context) = if command.is_some() {
            (format!("/api/session/{session_id}/command"), "command")
        } else {
            (format!("/api/session/{session_id}/prompt"), "prompt")
        };
        let response = self
            .call(endpoint, reqwest::Method::POST, &path, Some(&body), context)
            .await?;
        if command.is_some() {
            return Ok(None);
        }
        Ok(protocol::prompt_inbox_id(&response))
    }

    /// Resolves the skills and commands the turn's text may name.
    ///
    /// Discovery is bounded and only runs when the text could carry a token, so plain prose costs
    /// nothing. The checkout and the operator's home are the same sources OpenCode loads, so a name
    /// this scan cannot find is left as ordinary text rather than sent as an attachment the server
    /// would reject.
    async fn extension_catalog(&self, cwd: &Path, text: &str) -> Catalog {
        if !Catalog::may_invoke(text) {
            return Catalog::default();
        }
        let cwd = cwd.to_path_buf();
        let home = self.extension_home.clone();
        let list = tokio::task::spawn_blocking(move || {
            list_agent_extensions("opencode", Some(&cwd), home.as_deref())
        })
        .await
        .unwrap_or_default();
        let mut catalog = Catalog::default();
        for entry in list.extensions {
            match entry.kind {
                AgentExtensionKind::Skill => {
                    catalog.skills.insert(entry.name);
                }
                AgentExtensionKind::Command => {
                    catalog.commands.insert(entry.name);
                }
                AgentExtensionKind::Unknown => {}
            }
        }
        catalog
    }

    /// Force-stops the managed server that owns a job whose graceful cancel failed or timed out.
    ///
    /// Killing the server is only safe when this adapter owns it and no live turn still shares it.
    /// An attached operator server or a server shared with an active turn is never killed, so the
    /// original cancel error is returned unchanged instead.
    async fn kill_server_after_failed_cancel(
        &self,
        endpoint: &Arc<ServerEndpoint>,
        task_id: &str,
        error: AdapterError,
    ) -> Result<(), AdapterError> {
        if self.attached_url.is_some() || self.turns.has_live_turns() {
            return Err(error);
        }
        let (target_live, sibling_live) = {
            let jobs = self.jobs.lock_or_recover();
            let target_live = jobs.iter().any(|(job_id, tracking)| {
                job_id == task_id && tracking.live && same_endpoint(&tracking.endpoint, endpoint)
            });
            // Killing the server would also strand any sibling live job on the same endpoint with
            // a running task row; only the sole live job may take down its server.
            let sibling_live = jobs.iter().any(|(job_id, tracking)| {
                job_id != task_id && tracking.live && same_endpoint(&tracking.endpoint, endpoint)
            });
            (target_live, sibling_live)
        };
        if !target_live || sibling_live {
            return Err(error);
        }
        let mut managed = self.managed.lock().await;
        let Some(key) = managed
            .iter()
            .find(|(_, server)| same_endpoint(&server.endpoint, endpoint))
            .map(|(key, _)| key.clone())
        else {
            return Err(error);
        };
        let Some(server) = managed.remove(&key) else {
            return Err(error);
        };
        drop(managed);
        let removed: Vec<(String, JobTracking)> = {
            let mut jobs = self.jobs.lock_or_recover();
            let ids: Vec<String> = jobs
                .iter()
                .filter(|(_, tracking)| same_endpoint(&tracking.endpoint, &server.endpoint))
                .map(|(job_id, _)| job_id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|job_id| jobs.remove(&job_id).map(|tracking| (job_id, tracking)))
                .collect()
        };
        for (job_id, tracking) in removed {
            if let Some(runtime) = tracking.runtime.upgrade() {
                runtime.record_job(&job_id, false);
            }
        }
        server.process.terminate().await;
        Ok(())
    }

    /// Whether the adapter job registry still tracks a live provider background job.
    fn has_live_background_jobs(&self) -> bool {
        self.jobs
            .lock_or_recover()
            .values()
            .any(|tracking| tracking.live)
    }

    /// Drops every tracked background job owned by one cancelled turn, updating any surviving
    /// runtime's live job set, without touching other turns' or sessions' jobs.
    fn clear_turn_jobs(&self, turn_id: &str) {
        let removed: Vec<(String, JobTracking)> = {
            let mut jobs = self.jobs.lock_or_recover();
            let ids: Vec<String> = jobs
                .iter()
                .filter(|(_, tracking)| tracking.owner_turn_id == turn_id)
                .map(|(job_id, _)| job_id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|job_id| jobs.remove(&job_id).map(|tracking| (job_id, tracking)))
                .collect()
        };
        for (job_id, tracking) in removed {
            if let Some(runtime) = tracking.runtime.upgrade() {
                runtime.record_job(&job_id, false);
            }
        }
    }

    /// Live provider jobs owned by one session, captured before the registry entries are dropped.
    fn live_jobs_for_session(&self, session_id: &str) -> Vec<(String, Arc<ServerEndpoint>)> {
        self.jobs
            .lock_or_recover()
            .iter()
            .filter(|(_, tracking)| tracking.session_id == session_id && tracking.live)
            .map(|(job_id, tracking)| (job_id.clone(), Arc::clone(&tracking.endpoint)))
            .collect()
    }

    /// Live provider jobs owned by one turn, captured before the registry entries are dropped.
    fn live_jobs_for_turn(&self, turn_id: &str) -> Vec<(String, Arc<ServerEndpoint>)> {
        self.jobs
            .lock_or_recover()
            .iter()
            .filter(|(_, tracking)| tracking.owner_turn_id == turn_id && tracking.live)
            .map(|(job_id, tracking)| (job_id.clone(), Arc::clone(&tracking.endpoint)))
            .collect()
    }

    /// Best-effort cancellation of live provider jobs when their turn or session is torn down.
    async fn cancel_live_jobs(&self, jobs: Vec<(String, Arc<ServerEndpoint>)>) {
        for (job_id, endpoint) in jobs {
            let path = format!(
                "/api/experimental/job/{}/cancel",
                encode_path_segment(&job_id)
            );
            let cancelled = tokio::time::timeout(
                JOB_CANCEL_TIMEOUT,
                self.call(
                    &endpoint,
                    reqwest::Method::POST,
                    &path,
                    None,
                    "cancel background job",
                ),
            )
            .await;
            match cancelled {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => tracing::warn!(
                    %job_id,
                    %error,
                    "cancelling background job before releasing its owner failed"
                ),
                Err(_) => tracing::warn!(
                    %job_id,
                    "cancelling background job before releasing its owner timed out"
                ),
            }
        }
    }

    fn new_turn_runtime(
        &self,
        turn_id: &str,
        endpoint: Arc<ServerEndpoint>,
        session_id: String,
        model: String,
        owned_server: Option<Arc<ManagedServer>>,
    ) -> TurnRuntime {
        let usage_baseline = self
            .session_usages
            .lock_or_recover()
            .get(&session_id)
            .cloned()
            .unwrap_or_default();
        TurnRuntime {
            turn_id: turn_id.to_owned(),
            endpoint,
            session: Some(session_id),
            monitor: Arc::new(ActivityMonitor::new()),
            streamed_text: Mutex::new(String::new()),
            last_usage: Mutex::new(None),
            usage_baseline: Mutex::new(usage_baseline),
            session_usages: Arc::clone(&self.session_usages),
            step_usage: Mutex::new(None),
            step_clock: Mutex::new(StepClock::default()),
            form_fields: Mutex::new(HashMap::new()),
            subagents: Mutex::new(SubagentTracker::default()),
            jobs: Mutex::new(HashSet::new()),
            job_registry: Arc::clone(&self.jobs),
            job_wake: Notify::new(),
            completed: AtomicBool::new(false),
            completion_notify: Notify::new(),
            approval_sessions: Mutex::new(HashMap::new()),
            abort: Mutex::new(None),
            client: self.client.clone(),
            parent_idle: AtomicBool::new(false),
            wake_generation: AtomicU64::new(0),
            wake_grace: Mutex::new(None),
            completion_claimed: AtomicBool::new(false),
            last_own_frame: Mutex::new(Instant::now()),
            wait_timeout: self.background_wait_timeout,
            wait_serial: AtomicU64::new(0),
            wake_pending: Arc::clone(&self.wake_pending),
            wake_serial: Arc::clone(&self.wake_serial),
            wait: Mutex::new(None),
            model,
            owned_server: Mutex::new(owned_server),
            context_windows: Arc::clone(&self.context_windows),
        }
    }

    fn has_pending_wakes(&self) -> bool {
        !self.wake_pending.lock_or_recover().is_empty()
    }
}

/// Posts one best-effort session interrupt with a short timeout.
///
/// A 404/409 means the session already finished or is gone, which is idempotent for a cancel; any
/// other transport or status failure is logged and never blocks the rest of the caller. It is a
/// free function so the turn watchdog can stop a timed-out execution without holding the adapter.
async fn interrupt_session_best_effort(
    client: &reqwest::Client,
    endpoint: &ServerEndpoint,
    session_id: &str,
    context: &str,
) -> Option<Value> {
    let path = format!("/api/session/{session_id}/interrupt");
    let outcome = tokio::time::timeout(INTERRUPT_TIMEOUT, async {
        let response = authorized(client, endpoint, reqwest::Method::POST, &path)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        Ok::<_, reqwest::Error>((status, text))
    })
    .await;
    let (status, text) = match outcome {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => {
            tracing::warn!(%session_id, context, %error, "opencode interrupt failed");
            return None;
        }
        Err(_) => {
            tracing::warn!(%session_id, context, "opencode interrupt timed out");
            return None;
        }
    };
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::CONFLICT {
        tracing::debug!(%session_id, context, %status, "opencode session already settled");
        return None;
    }
    if !status.is_success() {
        tracing::warn!(%session_id, context, %status, "opencode interrupt was refused");
        return None;
    }
    if text.trim().is_empty() {
        return Some(Value::Null);
    }
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::warn!(%session_id, context, %error, "opencode interrupt answered non-JSON");
            None
        }
    }
}

#[async_trait]
impl ProviderAdapter for OpenCodeAdapter {
    fn provider_id(&self) -> &'static str {
        "opencode"
    }

    fn placeholder_model_id(&self) -> Option<&'static str> {
        Some(PLACEHOLDER_MODEL_ID)
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_active_steering: false,
            supports_queued_messages: true,
            supports_interrupt_restart: true,
            supports_active_approval: true,
            supports_reasoning_effort: true,
            supports_plan_mode: false,
            supports_session_resume: true,
            supports_session_fork: true,
            supports_agent_extensions: true,
            supports_subagent_events: true,
            supports_subagent_steer: true,
            supports_subagent_cancel: true,
            supports_child_approval: true,
            permission_modes: vec![
                PermissionMode::Supervised,
                PermissionMode::AutoAcceptEdits,
                PermissionMode::FullAccess,
            ],
        }
    }

    async fn probe_health(&self) -> ProviderHealth {
        if let Some(url) = &self.attached_url {
            return ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some(format!("attached to {url}")),
            };
        }
        match self.executable_program.as_deref() {
            Some(program) if program.is_file() => ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some(format!("{} (managed server)", program.display())),
            },
            Some(program) => ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some(format!("`{}` is not an executable file", program.display())),
            },
            None => ProviderHealth {
                status: ProviderHealthStatus::NotInstalled,
                detail: Some("`opencode` was not found on PATH".to_owned()),
            },
        }
    }

    async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        // Discovery must never hang, fail or start a server: a slow, unreachable or malformed
        // catalog degrades to the neutral default so thread creation still has a selectable model.
        // Only a configured or already running server is queried; the first turn or an explicit
        // on-demand refresh starts the managed child, and a later discovery then reuses it.
        let Some(endpoint) = self.discovery_endpoint().await else {
            return Ok(vec![fallback_model()]);
        };
        self.settle_catalog_bounded(&endpoint, CATALOG_TIMEOUT)
            .await
    }

    async fn list_models_on_demand(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
        let (endpoint, freshly_spawned) = match self.discovery_endpoint().await {
            Some(endpoint) => (endpoint, false),
            None => {
                if self.executable_program.is_none() {
                    return Ok(vec![fallback_model()]);
                }
                // A model probe never carries a scoped browser token: it starts or reuses the
                // no-access pool server so a later execution server is never polluted by it.
                match self
                    .managed_endpoint(PROBE_SERVER_KEY, &std::env::temp_dir(), &[], None)
                    .await
                {
                    Ok(endpoint) => (endpoint, true),
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "on-demand opencode server start failed; using the neutral catalog"
                        );
                        return Ok(vec![fallback_model()]);
                    }
                }
            }
        };
        let budget = if freshly_spawned {
            ON_DEMAND_SPAWN_CATALOG_TIMEOUT
        } else {
            CATALOG_TIMEOUT
        };
        self.settle_catalog_bounded(&endpoint, budget).await
    }

    async fn start_turn(
        &self,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        let (endpoint, owned_server) = self.endpoint(&ctx).await?;
        // The event subscription and the session setup are independent; starting both at once
        // overlaps the server handshake with the permission/model updates instead of running them
        // serially before the prompt.
        let desired_setup = Self::desired_session_setup(&ctx);
        let connect = async {
            let response = self
                .request(&endpoint, reqwest::Method::GET, "/api/event")
                .send()
                .await
                .map_err(|error| AdapterError::Io(format!("opencode event stream: {error}")))?;
            let response = ensure_success(response, "event stream").await?;
            let mut stream = Box::pin(response.bytes_stream());

            // The server only publishes to a stream that already reported `server.connected`, so
            // the prompt is sent after that frame instead of before the subscription exists.
            let mut decoder = protocol::SseDecoder::default();
            let mut pending = Vec::new();
            loop {
                let chunk = match stream.next().await {
                    Some(Ok(chunk)) => chunk,
                    Some(Err(error)) => {
                        return Err(AdapterError::Io(format!("opencode event stream: {error}")));
                    }
                    None => {
                        return Err(AdapterError::Io(
                            "opencode event stream closed before `server.connected`".to_owned(),
                        ));
                    }
                };
                for payload in decoder.push(&String::from_utf8_lossy(&chunk)) {
                    if protocol::is_connected(&payload) {
                        return Ok((stream, decoder, pending));
                    }
                    pending.push(payload);
                }
            }
        };
        let prepare_session = async {
            match ctx.provider_session_id.clone() {
                Some(session) => {
                    self.sync_session_setup(&endpoint, &session, &desired_setup)
                        .await?;
                    Ok(session)
                }
                None => self.create_session(&endpoint, &ctx, &desired_setup).await,
            }
        };
        let (connected, prepared_session) = tokio::join!(
            tokio::time::timeout(CONNECT_TIMEOUT, connect),
            prepare_session
        );
        let (stream, decoder, pending) = match connected {
            Ok(Ok(connected)) => connected,
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                return Err(AdapterError::Io(
                    "opencode event stream never reported `server.connected`".to_owned(),
                ));
            }
        };
        let session_id = prepared_session?;
        self.ensure_context_window(&endpoint, &ctx.model).await;
        let _ = tx
            .send(NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some(session_id.clone()),
            })
            .await;
        // Register the new turn before sending its prompt so an older turn's detached job watcher
        // can see this session already has a live owner when the prompt's execution starts.
        let runtime = Arc::new(self.new_turn_runtime(
            &ctx.turn_id,
            Arc::clone(&endpoint),
            session_id.clone(),
            ctx.model.clone(),
            owned_server,
        ));
        self.turns.insert(ctx.turn_id.clone(), runtime.clone());
        let had_pending_interrupt = ctx
            .provider_session_id
            .as_deref()
            .is_some_and(|session| self.take_pending_interrupt(session));
        let inbox_id = match self.send_message(&endpoint, &session_id, &ctx).await {
            Ok(inbox_id) => inbox_id,
            Err(error) => {
                self.turns.remove(&ctx.turn_id);
                return Err(error);
            }
        };
        let gate = match inbox_id {
            Some(inbox_id) => TurnGate::AwaitingInboxDelivery { inbox_id },
            None if had_pending_interrupt => TurnGate::IgnoringStaleInterrupt,
            None => TurnGate::Open,
        };

        let reader = TurnReader {
            client: self.client.clone(),
            endpoint,
            turns: Arc::clone(&self.turns),
            runtime: runtime.clone(),
            session_id: session_id.clone(),
            gate,
            decoder,
            pending,
            text: TextBuffer::default(),
            tx: tx.clone(),
        };
        let handle = tokio::spawn(reader.run(stream));
        *runtime.abort.lock_or_recover() = Some(handle.abort_handle());
        spawn_turn_watchdog(
            runtime.clone(),
            self.watchdog,
            tx,
            Arc::clone(&self.pending_interrupts),
        );

        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: Some(session_id),
        })
    }

    async fn attach_wake(
        &self,
        wake_key: &str,
        ctx: TurnContext,
        tx: mpsc::Sender<NormalizedAgentEvent>,
    ) -> Result<TurnHandle, AdapterError> {
        let slot = self
            .wake_pending
            .lock_or_recover()
            .remove(wake_key)
            .ok_or_else(|| {
                AdapterError::Internal(format!("opencode wake `{wake_key}` is no longer pending"))
            })?;
        let PendingWakeSlot {
            session_id,
            source_runtime,
            attach_tx,
            ..
        } = slot;
        if let Some(expected) = ctx.provider_session_id.as_deref()
            && expected != session_id
        {
            return Err(AdapterError::Protocol(
                "wake turn belongs to a replaced provider session".to_owned(),
            ));
        }
        let Some(old_runtime) = source_runtime.upgrade() else {
            return Err(AdapterError::Internal(
                "opencode wake source runtime is gone".to_owned(),
            ));
        };
        let runtime = Arc::new(self.new_turn_runtime(
            &ctx.turn_id,
            Arc::clone(&old_runtime.endpoint),
            session_id.clone(),
            ctx.model.clone(),
            None,
        ));
        if let Some(abort) = old_runtime.abort.lock_or_recover().clone() {
            *runtime.abort.lock_or_recover() = Some(abort);
        }
        self.turns.insert(ctx.turn_id.clone(), runtime.clone());
        spawn_turn_watchdog(
            runtime.clone(),
            self.watchdog,
            tx.clone(),
            Arc::clone(&self.pending_interrupts),
        );
        let _ = tx
            .send(NormalizedAgentEvent::TurnStarted {
                provider_session_id: Some(session_id.clone()),
            })
            .await;
        if attach_tx
            .send(WakeAttachRequest {
                runtime: Arc::clone(&runtime),
                tx: tx.clone(),
            })
            .is_err()
        {
            runtime.monitor.finish();
            runtime.mark_completed();
            self.turns.remove(&ctx.turn_id);
            let _ = tx
                .send(NormalizedAgentEvent::TurnFailed {
                    error_code: "wake_expired".to_owned(),
                    message: "the OpenCode wake execution is no longer available".to_owned(),
                })
                .await;
        }
        Ok(TurnHandle {
            thread_id: ctx.thread_id,
            turn_id: ctx.turn_id,
            provider_session_id: Some(session_id),
        })
    }

    async fn cancel_wake(&self, wake_key: &str) -> Result<(), AdapterError> {
        let slot = self.wake_pending.lock_or_recover().remove(wake_key);
        if let Some(slot) = slot
            && let Some(runtime) = slot.source_runtime.upgrade()
            && !self.turns.has_live_turn_for_session(&slot.session_id)
        {
            let _ = interrupt_session_best_effort(
                &self.client,
                &runtime.endpoint,
                &slot.session_id,
                "background wake cancel",
            )
            .await;
        }
        Ok(())
    }

    async fn steer_turn(
        &self,
        _handle: &TurnHandle,
        _input: SteerInput,
    ) -> Result<SteerAck, AdapterError> {
        Err(AdapterError::Unsupported(
            "opencode sessions accept a new prompt instead of in-turn steering".to_owned(),
        ))
    }

    async fn cancel(&self, handle: &TurnHandle) -> Result<(), AdapterError> {
        // Keep the shared server alive until the interrupt below is posted: removing the runtime
        // first empties the turn table, and the reaper must not terminate the server mid-interrupt.
        *self.last_used.lock_or_recover() = Instant::now();
        let live_jobs = self.live_jobs_for_turn(&handle.turn_id);
        let Some(runtime) = self.turns.remove(&handle.turn_id) else {
            // A completed turn can be pruned while its detached job watcher still holds the
            // runtime; cancel that watcher too so it stops consuming frames for the turn.
            let runtimes: Vec<Arc<TurnRuntime>> = self
                .jobs
                .lock_or_recover()
                .values()
                .filter(|tracking| tracking.owner_turn_id == handle.turn_id)
                .filter_map(|tracking| tracking.runtime.upgrade())
                .collect();
            for runtime in runtimes {
                runtime.monitor.cancel();
                if let Some(abort) = runtime.abort.lock_or_recover().take() {
                    abort.abort();
                }
            }
            self.cancel_live_jobs(live_jobs).await;
            self.clear_turn_jobs(&handle.turn_id);
            return Ok(());
        };
        let child_ids = runtime.subagents(|tracker| tracker.live_child_ids());
        runtime.monitor.cancel();
        if let Some(abort) = runtime.abort.lock_or_recover().take() {
            abort.abort();
        }
        self.cancel_live_jobs(live_jobs).await;
        self.clear_turn_jobs(&handle.turn_id);
        let owned_server = runtime.owned_server.lock_or_recover().take();
        if let Some(server) = owned_server {
            server.process.terminate().await;
        }
        let Some(session) = handle
            .provider_session_id
            .clone()
            .or_else(|| runtime.session.clone())
        else {
            return Ok(());
        };
        let endpoint = Arc::clone(&runtime.endpoint);
        if let Some(response) =
            interrupt_session_best_effort(&self.client, &endpoint, &session, "parent interrupt")
                .await
            && protocol::interrupt_acknowledged(&response)
        {
            self.mark_pending_interrupt(&session);
        }
        if !child_ids.is_empty() {
            // Every live child is interrupted concurrently so one slow or already-settled child
            // cannot delay or block the others.
            let interrupts = child_ids.iter().map(|child| {
                let endpoint = Arc::clone(&endpoint);
                async move {
                    interrupt_session_best_effort(
                        &self.client,
                        &endpoint,
                        child,
                        "child interrupt",
                    )
                    .await;
                }
            });
            futures_util::future::join_all(interrupts).await;
        }
        Ok(())
    }

    async fn steer_subagent(
        &self,
        handle: &TurnHandle,
        subagent_id: &str,
        text: &str,
    ) -> Result<(), AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        if !runtime.subagents(|tracker| tracker.accepts_control(subagent_id)) {
            return Err(AdapterError::Protocol(format!(
                "subagent run {subagent_id} is no longer actionable"
            )));
        }
        let path = format!("/api/session/{subagent_id}/prompt");
        self.call(
            &runtime.endpoint,
            reqwest::Method::POST,
            &path,
            Some(&json!({ "text": text })),
            "prompt",
        )
        .await?;
        Ok(())
    }

    async fn cancel_subagent(
        &self,
        handle: &TurnHandle,
        subagent_id: &str,
    ) -> Result<(), AdapterError> {
        let runtime = self
            .turns
            .get(&handle.turn_id)
            .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?;
        if !runtime.subagents(|tracker| tracker.accepts_control(subagent_id)) {
            return Err(AdapterError::Protocol(format!(
                "subagent run {subagent_id} is no longer actionable"
            )));
        }
        let path = format!("/api/session/{subagent_id}/interrupt");
        self.call(
            &runtime.endpoint,
            reqwest::Method::POST,
            &path,
            None,
            "interrupt",
        )
        .await?;
        Ok(())
    }

    /// A provider-native background job has a per-task stop in OpenCode; a tool-derived task can
    /// use the same endpoint when its tool call id is a tracked provider job id.
    fn can_cancel_background_task(&self, task: &BackgroundTaskSummary) -> bool {
        task.status == BackgroundTaskStatus::Running
            && (task.source == BackgroundTaskSource::ProviderJob
                || self.jobs.lock_or_recover().contains_key(&task.task_id))
    }

    async fn cancel_background_task(
        &self,
        handle: &TurnHandle,
        task_id: &str,
    ) -> Result<(), AdapterError> {
        // Prefer the adapter-level registry, which outlives TurnTable pruning; an active turn with
        // no observed job frame still resolves through its runtime for existing callers.
        let tracked_endpoint = self
            .jobs
            .lock_or_recover()
            .get(task_id)
            .map(|tracking| Arc::clone(&tracking.endpoint));
        let endpoint = match tracked_endpoint {
            Some(endpoint) => endpoint,
            None => self
                .turns
                .get(&handle.turn_id)
                .ok_or_else(|| AdapterError::Internal(format!("unknown turn {}", handle.turn_id)))?
                .endpoint
                .clone(),
        };
        let path = format!(
            "/api/experimental/job/{}/cancel",
            encode_path_segment(task_id)
        );
        // The provider owns the job's final state and publishes an `experimental.job.updated`
        // frame after accepting this request, so a success only reports that the cancel was
        // accepted and never waits for that frame. Adapter state is cleared here directly.
        let cancelled = tokio::time::timeout(
            JOB_CANCEL_TIMEOUT,
            self.call(
                &endpoint,
                reqwest::Method::POST,
                &path,
                None,
                "cancel background job",
            ),
        )
        .await;
        match cancelled {
            Ok(Ok(_)) => {
                let removed = self.jobs.lock_or_recover().remove(task_id);
                if let Some(tracking) = removed
                    && let Some(runtime) = tracking.runtime.upgrade()
                {
                    runtime.record_job(task_id, false);
                }
                if let Some(runtime) = self.turns.get(&handle.turn_id) {
                    runtime.record_job(task_id, false);
                }
                Ok(())
            }
            Ok(Err(error)) => {
                self.kill_server_after_failed_cancel(&endpoint, task_id, error)
                    .await
            }
            Err(_) => {
                let error = AdapterError::Io(format!(
                    "opencode cancel background job {task_id} timed out"
                ));
                self.kill_server_after_failed_cancel(&endpoint, task_id, error)
                    .await
            }
        }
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
        let Some(session) = runtime.approval_session(request_id) else {
            return Err(AdapterError::Protocol(format!(
                "no pending approval {request_id}"
            )));
        };
        let path = format!("/api/session/{session}/permission/{request_id}/reply");
        let replied = self
            .call(
                &runtime.endpoint,
                reqwest::Method::POST,
                &path,
                Some(&protocol::permission_reply(&decision)),
                "permission reply",
            )
            .await;
        // A rejected reply leaves the turn without an answer, so the silence budget is rearmed
        // before the error propagates and the watchdog can fail the turn instead of it waiting.
        runtime.monitor.resume();
        replied?;
        runtime.take_approval_session(request_id);
        Ok(())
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
        let Some(session) = runtime
            .approval_session(request_id)
            .or_else(|| session_for(&runtime, handle))
        else {
            return Err(AdapterError::Internal(
                "form reply needs a provider session".to_owned(),
            ));
        };
        let path = format!("/api/session/{session}/form/{request_id}/reply");
        let fields = runtime.form_fields(request_id);
        let replied = self
            .call(
                &runtime.endpoint,
                reqwest::Method::POST,
                &path,
                Some(&protocol::form_reply(&fields, &answers)),
                "form reply",
            )
            .await;
        // Same as an approval reply: a failed form answer must not keep the turn exempt from its
        // staged silence budget.
        runtime.monitor.resume();
        replied?;
        runtime.take_approval_session(request_id);
        Ok(())
    }

    async fn fork_session(&self, session_id: &str, _cwd: &Path) -> Result<String, AdapterError> {
        // A fork may arrive after the managed server was reaped, so it starts the child again in the
        // neutral discovery directory instead of failing on a missing server. Every session carries
        // its own `location`, so the server's working directory never decides where a fork runs.
        let endpoint = match &self.attached_url {
            Some(url) => Arc::new(ServerEndpoint {
                base_url: url.clone(),
                password: self.password.clone(),
            }),
            None => {
                // A fork is a bound-free probe, so it uses the no-access pool server and never a
                // thread-less execution token that could pollute a controller server.
                self.managed_endpoint(PROBE_SERVER_KEY, &std::env::temp_dir(), &[], None)
                    .await?
            }
        };
        let path = format!("/api/session/{session_id}/fork");
        let response = self
            .call(
                &endpoint,
                reqwest::Method::POST,
                &path,
                None,
                "fork session",
            )
            .await?;
        protocol::session_id_of(&response).ok_or_else(|| {
            AdapterError::Protocol("opencode fork response has no session id".to_owned())
        })
    }

    async fn generate_lightweight(
        &self,
        request: braid_core::ports::LightweightRequest,
    ) -> Result<String, AdapterError> {
        crate::lightweight::generate_via_turn(self, request).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AdapterError> {
        self.take_pending_interrupt(session_id);
        self.forget_session_setup(session_id);
        self.session_usages.lock_or_recover().remove(session_id);
        // A service job can outlive its owning completed turn; stop its live provider jobs before
        // dropping the tracking so deleting or archiving the thread does not leak the process.
        let live_jobs = self.live_jobs_for_session(session_id);
        self.cancel_live_jobs(live_jobs).await;
        // Its watcher is aborted above, so drop every registry entry of the closed session rather
        // than leaving live tombstones that block the reaper forever. Other sessions' jobs stay.
        self.jobs
            .lock_or_recover()
            .retain(|_, tracking| tracking.session_id != session_id);
        self.wake_pending
            .lock_or_recover()
            .retain(|_, slot| slot.session_id != session_id);
        for runtime in self.turns.take_session(session_id) {
            runtime.monitor.cancel();
            if let Some(abort) = runtime.abort.lock_or_recover().take() {
                abort.abort();
            }
            let owned_server = runtime.owned_server.lock_or_recover().take();
            if let Some(server) = owned_server {
                server.process.terminate().await;
            }
        }
        // The managed child is shared with sibling sessions and every later turn, so closing one
        // session only releases its tracking state; `reap_idle_processes` stops the server once it
        // is unused and `Drop` terminates it immediately. A lightweight turn's dedicated server is
        // owned by its runtime and is terminated here instead.
        Ok(())
    }

    async fn delete_session_records(
        &self,
        home: &Path,
        session_id: &str,
    ) -> Result<ProviderSessionCleanup, AdapterError> {
        agent_session_cleanup::validate_session_id(session_id).map_err(AdapterError::Internal)?;
        if let Some(attached_url) = self.attached_url.as_ref() {
            let endpoint = ServerEndpoint {
                base_url: attached_url.clone(),
                password: self.password.clone(),
            };
            let response = authorized(
                &self.client,
                &endpoint,
                reqwest::Method::DELETE,
                &format!("/api/session/{session_id}"),
            )
            .send()
            .await
            .map_err(|error| {
                AdapterError::Io(format!("opencode delete session failed: {error}"))
            })?;
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(ProviderSessionCleanup::NotFound);
            }
            ensure_success(response, "delete session").await?;
            return Ok(ProviderSessionCleanup::Deleted { removed: 1 });
        }
        let Some(program) = self.executable_program.as_ref() else {
            return Err(AdapterError::Unsupported(
                "opencode executable not found".to_owned(),
            ));
        };
        let program = program.to_string_lossy().into_owned();
        let args = vec![
            "session".to_owned(),
            "delete".to_owned(),
            session_id.to_owned(),
        ];
        agent_session_cleanup::run_cleanup_command(&program, &args, &[], home).await?;
        Ok(ProviderSessionCleanup::Deleted { removed: 1 })
    }

    /// Forgets the managed servers and session tracking that belonged to one archived thread.
    ///
    /// The managed child is shared across threads, so closing the thread's session only releases
    /// its tracking state; `reap_idle_processes` stops the server once it is unused and `Drop`
    /// terminates it immediately.
    async fn release_thread_processes(
        &self,
        _thread_id: &str,
        session_id: Option<&str>,
    ) -> Result<(), AdapterError> {
        if let Some(session_id) = session_id {
            self.close_session(session_id).await?;
        }
        Ok(())
    }

    /// Terminates the shared managed server once no turn is active and the idle budget elapsed.
    ///
    /// An attached server belongs to the operator, so it is never reaped here. The shared server is
    /// what leaks without this: `opencode serve` outlives its stdin, so only an explicit stop ends it.
    /// The lock order is turns → last_used → managed, and no std mutex guard outlives an await.
    async fn reap_idle_processes(&self) {
        if self.attached_url.is_some() {
            return;
        }
        // A live background job or a provider wake awaiting attachment may still receive updates
        // on its detached watcher stream after its owning turn finished, so its managed server
        // must stay alive until the job ends or the wake is attached or discarded.
        if self.has_live_background_jobs() || self.has_pending_wakes() {
            return;
        }
        if !self.turns.all_idle(self.idle_reap) {
            return;
        }
        let idle_elapsed = self.last_used.lock_or_recover().elapsed() >= self.idle_reap;
        if !idle_elapsed {
            return;
        }
        let mut managed = self.managed.lock().await;
        // Re-check under the lock: a turn may have spawned a server and refreshed `last_used` after
        // the unlocked check above but before this acquisition.
        if self.has_live_background_jobs() || self.has_pending_wakes() {
            return;
        }
        let idle_elapsed = self.last_used.lock_or_recover().elapsed() >= self.idle_reap;
        if !idle_elapsed {
            return;
        }
        if !managed.is_empty() {
            let servers: Vec<Arc<ManagedServer>> =
                managed.drain().map(|(_, server)| server).collect();
            for server in servers {
                server.process.terminate().await;
            }
            // Every server is gone, so no late reply can resolve against its sessions.
            self.turns.clear();
        }
        drop(managed);
        let mut restricted = self.managed_restricted.lock().await;
        for (_, server) in restricted.drain() {
            server.process.terminate().await;
        }
    }
}

/// Guards a turn against frames that belong to the previous execution on the same session.
///
/// OpenCode interrupts asynchronously on a shared session event bus. When a turn restarts on the
/// same provider session, the interrupted run's trailing frames — including its terminal
/// `session.execution.interrupted` — can arrive after the new stream subscribed.
enum TurnGate {
    /// Every frame for this session belongs to the active turn.
    Open,
    /// Drops frames until OpenCode delivers the exact prompt inbox id returned by `POST /prompt`.
    AwaitingInboxDelivery { inbox_id: String },
    /// Fallback for servers that do not return `data.id` on `POST /prompt`: drops one leading
    /// `session.execution.interrupted` after a `cancel()` on the same session before new progress.
    IgnoringStaleInterrupt,
}

/// Reads the event stream of one turn and publishes its normalised events.
///
/// The turn stays tracked after its terminal event so a permission or form reply that arrives later
/// still resolves against the same server session; `close_session` and `cancel` release it.
struct TurnReader {
    client: reqwest::Client,
    endpoint: Arc<ServerEndpoint>,
    turns: Arc<TurnTable>,
    runtime: Arc<TurnRuntime>,
    session_id: String,
    gate: TurnGate,
    decoder: protocol::SseDecoder,
    pending: Vec<String>,
    /// Text deltas of child sessions waiting for their 50 ms / 1 KiB batch to complete.
    text: TextBuffer,
    tx: mpsc::Sender<NormalizedAgentEvent>,
}

impl TurnReader {
    async fn run<S, B>(mut self, mut stream: S)
    where
        S: Stream<Item = Result<B, reqwest::Error>> + Unpin,
        B: AsRef<[u8]>,
    {
        let mut decoder = std::mem::take(&mut self.decoder);
        let mut queued: VecDeque<String> = std::mem::take(&mut self.pending).into();
        loop {
            let terminal = self.read_turn(&mut stream, &mut decoder, &mut queued).await;
            if self.runtime.monitor.is_cancelled() {
                return;
            }
            if !terminal {
                reconcile(
                    &self.client,
                    &self.endpoint,
                    &self.runtime,
                    &self.session_id,
                    &self.tx,
                )
                .await;
                // The stream is already closed, so no watcher can observe remaining jobs; converge
                // them instead of leaving live registry entries to block the reaper forever.
                if self.runtime.has_live_jobs() {
                    converge_live_jobs(&self.runtime, &self.tx).await;
                }
                return;
            }
            if !self.runtime.is_completed() || !self.runtime.has_live_jobs() {
                return;
            }
            match self
                .watch_background_jobs(&mut stream, &mut decoder, queued)
                .await
            {
                WatchOutcome::Done => return,
                WatchOutcome::Attached {
                    buffered,
                    overflowed,
                } => {
                    if overflowed {
                        self.runtime.monitor.finish();
                        self.runtime.mark_completed();
                        let _ = self
                            .tx
                            .send(NormalizedAgentEvent::TurnFailed {
                                error_code: "wake_buffer_overflow".to_owned(),
                                message: "the OpenCode wake run buffered more frames than Braid \
                                          could attach"
                                    .to_owned(),
                            })
                            .await;
                        return;
                    }
                    queued = buffered;
                    continue;
                }
            }
        }
    }

    /// Reads one active turn until its terminal event or the event stream closes.
    async fn read_turn<S, B>(
        &mut self,
        stream: &mut S,
        decoder: &mut protocol::SseDecoder,
        queued: &mut VecDeque<String>,
    ) -> bool
    where
        S: Stream<Item = Result<B, reqwest::Error>> + Unpin,
        B: AsRef<[u8]>,
    {
        let mut terminal = false;
        while let Some(payload) = queued.pop_front() {
            if self.runtime.monitor.is_cancelled() || self.runtime.is_completed() {
                break;
            }
            terminal = ingest(
                &self.runtime,
                &self.session_id,
                &mut self.gate,
                &mut self.text,
                &payload,
                &self.tx,
            )
            .await;
            if terminal {
                break;
            }
        }
        while !terminal && !self.runtime.monitor.is_cancelled() && !self.runtime.is_completed() {
            // A buffered text batch must reach its consumer even while the stream stays silent, so
            // the next frame competes with the batch's deadline. A completion published by another
            // task (the wake grace) also wakes this loop so it stops reading turn frames. `StreamExt::next`
            // and the sleep are both cancel-safe, so losing the race drops neither a frame nor the batch.
            let next = match self.text.deadline() {
                None => {
                    tokio::select! {
                        biased;
                        _ = self.runtime.completion_notify.notified() => continue,
                        next = stream.next() => next,
                    }
                }
                Some(deadline) => {
                    tokio::select! {
                        biased;
                        _ = self.runtime.completion_notify.notified() => continue,
                        () = tokio::time::sleep_until(deadline.into()) => {
                            self.flush_text().await;
                            continue;
                        }
                        next = stream.next() => next,
                    }
                }
            };
            let Some(next) = next else {
                break;
            };
            let Ok(chunk) = next else {
                break;
            };
            let payloads = decoder.push(&String::from_utf8_lossy(chunk.as_ref()));
            let mut iter = payloads.into_iter();
            while let Some(payload) = iter.next() {
                if self.runtime.is_completed() {
                    queued.extend(iter);
                    break;
                }
                terminal = ingest(
                    &self.runtime,
                    &self.session_id,
                    &mut self.gate,
                    &mut self.text,
                    &payload,
                    &self.tx,
                )
                .await;
                if terminal || self.runtime.monitor.is_cancelled() {
                    queued.extend(iter);
                    break;
                }
            }
        }
        let completed_externally =
            !terminal && !self.runtime.monitor.is_cancelled() && self.runtime.is_completed();
        if completed_externally {
            terminal = true;
        }
        if !completed_externally {
            // Whatever is still buffered belongs before the recovered suffix and the terminal event.
            self.flush_text().await;
        }
        terminal
    }

    /// Keeps the turn's SSE stream alive after `TurnCompleted` while this turn still has live
    /// background jobs, forwarding their status updates and watching for the provider wake run.
    ///
    /// The watcher exits once its live jobs are gone without a wake request, the bounded wake grace
    /// expires, or the stream closes. A `session.execution.started` for the same session after a
    /// completed/failed job is the provider wake: the adapter announces it to the host and buffers
    /// the wake execution's frames until the host attaches a new turn.
    async fn watch_background_jobs<S, B>(
        &mut self,
        stream: &mut S,
        decoder: &mut protocol::SseDecoder,
        mut queued: VecDeque<String>,
    ) -> WatchOutcome
    where
        S: Stream<Item = Result<B, reqwest::Error>> + Unpin,
        B: AsRef<[u8]>,
    {
        let mut wake_candidate = false;
        let mut grace_deadline: Option<tokio::time::Instant> = None;
        loop {
            if self.runtime.monitor.is_cancelled() {
                return WatchOutcome::Done;
            }
            if !self.runtime.has_live_jobs() {
                if !wake_candidate {
                    return WatchOutcome::Done;
                }
                if grace_deadline.is_none() {
                    grace_deadline = Some(tokio::time::Instant::now() + TURN_WAKE_GRACE);
                }
            }
            if let Some(payload) = queued.pop_front() {
                let Ok(frame) = serde_json::from_str::<Value>(&payload) else {
                    continue;
                };
                if protocol::is_new_execution_started(&frame, &self.session_id)
                    && !self.turns.has_live_turn_for_session(&self.session_id)
                {
                    let mut initial = VecDeque::new();
                    initial.push_back(payload);
                    initial.extend(queued.drain(..));
                    return self.begin_wake_attach(stream, decoder, initial).await;
                }
                if let Some(job) = protocol::job_update(&frame, &self.session_id) {
                    let terminal_wake = matches!(
                        job.status,
                        BackgroundTaskStatus::Completed | BackgroundTaskStatus::Failed
                    ) && !background_tasks::command_is_service(
                        job.command.as_deref().unwrap_or(""),
                    );
                    apply_job_update(&self.runtime, &self.session_id, job, &self.tx, true).await;
                    if terminal_wake {
                        wake_candidate = true;
                    }
                }
                continue;
            }
            let notified = self.runtime.job_wake.notified();
            tokio::pin!(notified);
            let next = match grace_deadline {
                Some(deadline) => {
                    tokio::select! {
                        biased;
                        _ = &mut notified => continue,
                        () = tokio::time::sleep_until(deadline) => return WatchOutcome::Done,
                        next = stream.next() => next,
                    }
                }
                None => {
                    tokio::select! {
                        biased;
                        _ = &mut notified => continue,
                        next = stream.next() => next,
                    }
                }
            };
            let Some(next) = next else {
                if self.runtime.has_live_jobs() {
                    converge_live_jobs(&self.runtime, &self.tx).await;
                }
                return WatchOutcome::Done;
            };
            let Ok(chunk) = next else {
                if self.runtime.has_live_jobs() {
                    converge_live_jobs(&self.runtime, &self.tx).await;
                }
                return WatchOutcome::Done;
            };
            queued.extend(decoder.push(&String::from_utf8_lossy(chunk.as_ref())));
        }
    }

    /// Registers one pending provider wake and announces it on the source turn's event channel.
    async fn begin_wake_attach<S, B>(
        &mut self,
        stream: &mut S,
        decoder: &mut protocol::SseDecoder,
        initial: VecDeque<String>,
    ) -> WatchOutcome
    where
        S: Stream<Item = Result<B, reqwest::Error>> + Unpin,
        B: AsRef<[u8]>,
    {
        let Some(session_id) = self.runtime.session.clone() else {
            return WatchOutcome::Done;
        };
        let serial = self.runtime.wake_serial.fetch_add(1, Ordering::SeqCst) + 1;
        let wake_key = format!("{}:{}:{}", session_id, self.runtime.turn_id, serial);
        let (attach_tx, attach_rx) = oneshot::channel();
        self.runtime.wake_pending.lock_or_recover().insert(
            wake_key.clone(),
            PendingWakeSlot {
                session_id: session_id.clone(),
                source_runtime: Arc::downgrade(&self.runtime),
                attach_tx,
            },
        );
        if self
            .tx
            .send(NormalizedAgentEvent::WakeRequested {
                wake_key: wake_key.clone(),
                provider_session_id: session_id,
            })
            .await
            .is_err()
        {
            self.discard_pending_wake(&wake_key);
            return WatchOutcome::Done;
        }
        self.wait_for_wake_attach(stream, decoder, initial, wake_key, attach_rx)
            .await
    }

    /// Buffers the wake execution's own frames until the host attaches a turn or the bounded
    /// attach window expires.
    async fn wait_for_wake_attach<S, B>(
        &mut self,
        stream: &mut S,
        decoder: &mut protocol::SseDecoder,
        initial: VecDeque<String>,
        wake_key: String,
        mut attach_rx: oneshot::Receiver<WakeAttachRequest>,
    ) -> WatchOutcome
    where
        S: Stream<Item = Result<B, reqwest::Error>> + Unpin,
        B: AsRef<[u8]>,
    {
        let mut queue = initial;
        let mut buffered = VecDeque::new();
        let mut children = HashSet::new();
        let mut buffered_bytes = 0usize;
        let mut overflowed = false;
        let deadline = tokio::time::Instant::now() + WAKE_ATTACH_TIMEOUT;
        loop {
            while let Some(payload) = queue.pop_front() {
                let Ok(frame) = serde_json::from_str::<Value>(&payload) else {
                    continue;
                };
                if let Some(job) = protocol::job_update(&frame, &self.session_id) {
                    let old_job = self.runtime.jobs.lock_or_recover().contains(&job.job_id);
                    if old_job {
                        apply_job_update(&self.runtime, &self.session_id, job, &self.tx, true)
                            .await;
                        continue;
                    }
                }
                if !wake_frame_belongs(&frame, &self.session_id, &mut children) {
                    continue;
                }
                if !overflowed {
                    buffered_bytes = buffered_bytes.saturating_add(payload.len());
                    if buffered.len() >= MAX_WAKE_BUFFER_FRAMES
                        || buffered_bytes > MAX_WAKE_BUFFER_BYTES
                    {
                        overflowed = true;
                        buffered.clear();
                    } else {
                        buffered.push_back(payload);
                    }
                }
            }
            tokio::select! {
                biased;
                attach = &mut attach_rx => {
                    return match attach {
                        Ok(WakeAttachRequest { runtime, tx }) => {
                            self.runtime = runtime;
                            self.tx = tx;
                            self.gate = TurnGate::Open;
                            self.text = TextBuffer::default();
                            WatchOutcome::Attached {
                                buffered,
                                overflowed,
                            }
                        }
                        Err(_) => WatchOutcome::Done,
                    };
                }
                () = tokio::time::sleep_until(deadline) => {
                    self.discard_pending_wake(&wake_key);
                    return WatchOutcome::Done;
                }
                next = stream.next() => {
                    match next {
                        Some(Ok(chunk)) => {
                            queue.extend(decoder.push(&String::from_utf8_lossy(chunk.as_ref())));
                        }
                        _ => {
                            self.discard_pending_wake(&wake_key);
                            if self.runtime.has_live_jobs() {
                                converge_live_jobs(&self.runtime, &self.tx).await;
                            }
                            return WatchOutcome::Done;
                        }
                    }
                }
            }
        }
    }

    fn discard_pending_wake(&self, wake_key: &str) {
        self.runtime.wake_pending.lock_or_recover().remove(wake_key);
    }

    /// Publishes the buffered child text batch, if one is pending.
    async fn flush_text(&mut self) {
        if let Some(batch) = self.text.take() {
            publish_subagent_text(&self.tx, batch).await;
        }
    }
}

/// Whether a raw frame belongs to the provider wake execution of `session_id`.
fn wake_frame_belongs(frame: &Value, session_id: &str, children: &mut HashSet<String>) -> bool {
    if let Some(child) = protocol::child_session(frame, session_id) {
        children.insert(child.session_id);
        return true;
    }
    if frame.get("type").and_then(Value::as_str) == Some("form.created")
        && let Some(owner) = frame
            .get("data")
            .and_then(|data| data.get("form"))
            .and_then(|form| form.get("sessionID"))
            .and_then(Value::as_str)
    {
        return owner == session_id || children.contains(owner);
    }
    match protocol::frame_session(frame) {
        Some(owner) => owner == session_id || children.contains(owner),
        None => false,
    }
}

/// Publishes one buffered child text batch as a single subagent item.
async fn publish_subagent_text(tx: &mpsc::Sender<NormalizedAgentEvent>, batch: TextBatch) {
    let _ = tx
        .send(NormalizedAgentEvent::SubagentItem {
            subagent_id: batch.subagent_id,
            kind: batch.kind,
            text: batch.text,
            blob_sha256: None,
        })
        .await;
}

/// Publishes the buffered child text now, so a following item of another kind stays ordered.
async fn flush_subagent_text(text: &mut TextBuffer, tx: &mpsc::Sender<NormalizedAgentEvent>) {
    if let Some(batch) = text.take() {
        publish_subagent_text(tx, batch).await;
    }
}

/// Emits a failed terminal update for every still-live job of a turn whose SSE stream closed before
/// the provider reported those jobs' terminal states, and clears them from runtime and registry.
async fn converge_live_jobs(runtime: &TurnRuntime, tx: &mpsc::Sender<NormalizedAgentEvent>) {
    let ids: Vec<String> = runtime.jobs.lock_or_recover().iter().cloned().collect();
    for job_id in ids {
        runtime.record_job(&job_id, false);
        {
            let mut registry = runtime.job_registry.lock_or_recover();
            if let Some(tracking) = registry.get_mut(&job_id)
                && tracking.owner_turn_id == runtime.turn_id
            {
                tracking.live = false;
            }
        }
        let _ = tx
            .send(NormalizedAgentEvent::BackgroundJobUpdated {
                job_id: job_id.clone(),
                title: None,
                command: None,
                output_preview: Some(
                    "OpenCode event stream closed before the background job reported terminal"
                        .to_owned(),
                ),
                status: BackgroundTaskStatus::Failed,
            })
            .await;
        let _ = tx
            .send(NormalizedAgentEvent::BackgroundJobStreamClosed { job_id })
            .await;
    }
}

/// Applies one background job frame to the adapter registry and this turn's job set.
///
/// Only the owning turn or its detached post-turn watcher may emit updates for a tracked job, so a
/// new turn on the same OpenCode session never duplicates an old turn's job stream. A frame for an
/// unknown job is still emitted by the active turn (and registered), preserving terminal-only
/// failed/cancelled streams; a watcher emits only jobs already tracked for its turn.
async fn apply_job_update(
    runtime: &Arc<TurnRuntime>,
    session_id: &str,
    job: protocol::JobStatus,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
    watcher: bool,
) {
    let running = job.status == BackgroundTaskStatus::Running;
    let owned = {
        let mut registry = runtime.job_registry.lock_or_recover();
        match registry.get_mut(&job.job_id) {
            Some(tracking) => {
                if tracking.owner_turn_id != runtime.turn_id {
                    false
                } else {
                    tracking.live = running;
                    true
                }
            }
            None if watcher => false,
            None => {
                registry.insert(
                    job.job_id.clone(),
                    JobTracking {
                        endpoint: Arc::clone(&runtime.endpoint),
                        session_id: session_id.to_owned(),
                        owner_turn_id: runtime.turn_id.clone(),
                        runtime: Arc::downgrade(runtime),
                        live: running,
                    },
                );
                true
            }
        }
    };
    if !owned {
        return;
    }
    runtime.record_job(&job.job_id, running);
    let _ = tx
        .send(NormalizedAgentEvent::BackgroundJobUpdated {
            job_id: job.job_id,
            title: job.title,
            command: job.command,
            output_preview: job.output_preview,
            status: job.status,
        })
        .await;
}

/// Normalises one payload and publishes it, reporting whether it ended the turn.
///
/// Every decoded frame proves the stream is alive, so the activity monitor is touched before the
/// payload is classified. A `session.usage.updated` frame only refreshes the running accounting and
/// is not published, while a completion without its own accounting reuses the newest tokens seen.
/// A child session's frames are projected onto the parent stream as subagent events and never reach
/// the parent's own text, reasoning or tool stream.
async fn ingest(
    runtime: &Arc<TurnRuntime>,
    session_id: &str,
    gate: &mut TurnGate,
    text: &mut TextBuffer,
    payload: &str,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) -> bool {
    let Ok(frame) = serde_json::from_str::<Value>(payload) else {
        return false;
    };
    // The shared event stream also carries other Braid turns and unrelated clients of the same
    // server, so only this turn's own parent, child and child-announcement frames reset its quiet
    // window: a foreign frame proves the server is alive, never that this turn is.
    let owner = protocol::frame_session(&frame);
    if owner == Some(session_id)
        || owner.is_some_and(|owner| runtime.subagents(|tracker| tracker.is_child(owner)))
        || protocol::child_session(&frame, session_id).is_some()
    {
        runtime.monitor.touch();
        runtime.touch_own();
    }
    match gate {
        TurnGate::Open => {}
        TurnGate::AwaitingInboxDelivery { inbox_id } => {
            if protocol::inbox_delivered(&frame, session_id) == Some(inbox_id.as_str()) {
                *gate = TurnGate::Open;
                return false;
            }
            if protocol::inbox_cancelled(&frame, session_id) == Some(inbox_id.as_str()) {
                *gate = TurnGate::Open;
                flush_subagent_text(text, tx).await;
                finish_open_children(runtime, SubagentStatus::Failed, tx).await;
                runtime.end_wait(WaitOutcome::Failed, tx).await;
                runtime.monitor.finish();
                runtime.clear_streamed();
                let _ = tx
                    .send(NormalizedAgentEvent::TurnFailed {
                        error_code: "execution_interrupted".to_owned(),
                        message: sanitize_provider_message(
                            "opencode prompt was cancelled before delivery",
                        ),
                    })
                    .await;
                runtime.mark_completed();
                return true;
            }
            return false;
        }
        TurnGate::IgnoringStaleInterrupt => {
            if protocol::is_execution_interrupted(&frame, session_id) {
                *gate = TurnGate::Open;
                return false;
            }
            if protocol::is_execution_started(&frame, session_id)
                || protocol::inbox_delivered(&frame, session_id).is_some()
                || protocol::translate(&frame, session_id).is_some()
            {
                *gate = TurnGate::Open;
            }
        }
    }
    // A new parent execution (the wake run) means the parent is no longer idle: its own staged
    // silence budget applies again and a pending grace must never complete the turn under it.
    if protocol::is_execution_started(&frame, session_id) {
        runtime.end_wait(WaitOutcome::Woke, tx).await;
        runtime.resume_parent();
    }
    if let Some(job) = protocol::job_update(&frame, session_id) {
        apply_job_update(runtime, session_id, job, tx, false).await;
        return false;
    }
    if let Some(started) = protocol::step_started_at(&frame, session_id) {
        runtime.step_started(started);
        return false;
    }
    if let Some(streamed) = protocol::step_streamed_at(&frame, session_id) {
        runtime.step_streamed(streamed);
        return false;
    }
    if let Some(step) = protocol::step_usage(&frame, session_id) {
        runtime.finish_step(step, protocol::frame_created(&frame));
        if let (Some(used_tokens), Some(window_tokens)) = (
            protocol::step_context_tokens(&frame, session_id),
            runtime.context_window(),
        ) {
            let _ = tx
                .send(NormalizedAgentEvent::ContextUsageUpdated {
                    used_tokens,
                    window_tokens,
                })
                .await;
        }
        return false;
    }
    if let Some(cumulative) = protocol::usage_update(&frame, session_id) {
        let delta = runtime.turn_usage_delta(&cumulative);
        runtime.record_usage(&Some(delta));
        runtime.record_session_usage(session_id, cumulative);
        return false;
    }
    if let Some(child) = protocol::child_session(&frame, session_id) {
        // A replayed announcement must not register the same child twice.
        if runtime.subagents(|tracker| tracker.is_child(&child.session_id)) {
            return false;
        }
        let started =
            runtime.subagents(|tracker| tracker.start_child(&child.session_id, &child.title));
        let _ = tx
            .send(NormalizedAgentEvent::SubagentStarted {
                subagent_id: started.subagent_id,
                parent_tool_call_id: started.parent_tool_call_id,
                title: started.title,
                prompt: started.prompt,
                capabilities: subagent_capabilities(),
            })
            .await;
        runtime.sync_wait(tx, WaitOutcome::Completed).await;
        return false;
    }
    if let Some((request_id, request)) = protocol::form_request(&frame) {
        let child = request
            .payload
            .get("sessionID")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if child != session_id && runtime.subagents(|tracker| tracker.is_child(&child)) {
            return ingest_child_form(runtime, &child, request_id, request, tx).await;
        }
    }
    if let Some(frame_session) = protocol::frame_session(&frame)
        && frame_session != session_id
        && runtime.subagents(|tracker| tracker.is_child(frame_session))
    {
        return ingest_child(runtime, frame_session, &frame, text, tx).await;
    }
    // Every remaining parent-side handler assumes the frame belongs to this turn's parent or
    // one of its children. The shared event stream broadcasts other sessions too, so a foreign
    // frame must not reach title, tool bookkeeping, launch pairing or translation.
    if let Some(owner) = owner
        && owner != session_id
    {
        return false;
    }
    // A rename of this turn's own session is the title the provider generated; a child rename was
    // already routed to its child run and a foreign rename is dropped like every foreign frame.
    if let Some((renamed_session, title)) = protocol::title_updated(&frame)
        && renamed_session == session_id
    {
        let _ = tx
            .send(NormalizedAgentEvent::TitleSuggested { title })
            .await;
        return false;
    }
    if let Some((tool_id, tool_name)) = protocol::tool_started_name(&frame, session_id) {
        runtime.subagents(|tracker| tracker.record_tool_name(tool_id, tool_name));
    }
    let known_tool_name = frame
        .get("data")
        .and_then(|data| data.get("id"))
        .and_then(Value::as_str)
        .and_then(|id| runtime.subagents(|tracker| tracker.tool_name(id)));
    match protocol::task_launch_with_name(&frame, session_id, known_tool_name.as_deref()) {
        Some(protocol::TaskLaunch::New(launch)) => {
            runtime.subagents(|tracker| tracker.record_launch(launch));
        }
        Some(protocol::TaskLaunch::FollowUp {
            tool_call_id,
            target_session_id,
        }) => {
            runtime.subagents(|tracker| {
                tracker.record_follow_up(&tool_call_id, &target_session_id);
            });
        }
        None => {}
    }
    if let Some(result) = protocol::task_result(&frame, session_id) {
        let outcome = runtime.subagents(|tracker| {
            tracker.finish_for_tool(
                &result.tool_call_id,
                result.child_session_id.as_deref(),
                result.failed,
                result.background,
                result.result_preview,
            )
        });
        flush_subagent_text(text, tx).await;
        if let Some(started) = outcome.calibrated {
            let _ = tx
                .send(NormalizedAgentEvent::SubagentStarted {
                    subagent_id: started.subagent_id,
                    parent_tool_call_id: started.parent_tool_call_id,
                    title: started.title,
                    prompt: started.prompt,
                    capabilities: subagent_capabilities(),
                })
                .await;
        }
        if let Some(finished) = outcome.finished {
            publish_finished(tx, finished).await;
        }
    }
    let Some(mut event) = protocol::translate(&frame, session_id) else {
        return false;
    };
    if let NormalizedAgentEvent::ApprovalRequested {
        request_id,
        kind: ApprovalKind::UserInputQuestion,
        request,
    } = &event
    {
        runtime.record_form(request_id, protocol::form_fields(&request.payload));
    }
    if let NormalizedAgentEvent::ApprovalRequested { request_id, .. } = &event {
        runtime.record_approval_session(request_id, session_id);
    }
    match &event {
        NormalizedAgentEvent::ToolStarted { .. } => {
            runtime.monitor.set_stage(ActivityStage::ToolRunning);
        }
        NormalizedAgentEvent::ToolCompleted { .. } | NormalizedAgentEvent::TextDelta { .. } => {
            runtime.monitor.set_stage(ActivityStage::Streaming);
        }
        NormalizedAgentEvent::ReasoningDelta { .. } => {
            runtime.monitor.set_stage(ActivityStage::Reasoning);
        }
        NormalizedAgentEvent::ApprovalRequested { .. } => runtime.monitor.pause(),
        _ => {}
    }
    let completed_usage = match &event {
        NormalizedAgentEvent::TurnCompleted { usage } => {
            usage.clone().or_else(|| runtime.turn_usage())
        }
        _ => None,
    };
    if let Some(usage) = completed_usage {
        runtime.record_usage(&Some(usage.clone()));
        event = NormalizedAgentEvent::TurnCompleted { usage: Some(usage) };
    }
    let terminal = match &event {
        NormalizedAgentEvent::TextDelta { text, .. } => {
            runtime.record_streamed(text);
            false
        }
        NormalizedAgentEvent::TurnCompleted { .. } => {
            // A live delegated child session still keeps the turn open for its wake run; a
            // background job does not, because its updates continue on a detached watcher after
            // this turn's terminal event.
            if runtime.subagents(|tracker| tracker.any_live()) {
                runtime.enter_parent_idle();
                runtime.sync_wait(tx, WaitOutcome::Completed).await;
                return false;
            }
            if !runtime.claim_completion() {
                return false;
            }
            runtime.disarm_wake_grace();
            runtime.end_wait(WaitOutcome::Completed, tx).await;
            flush_subagent_text(text, tx).await;
            publish_turn_completed(runtime, session_id, tx).await;
            return true;
        }
        NormalizedAgentEvent::TurnFailed { .. } | NormalizedAgentEvent::AuthRequired { .. } => {
            if !runtime.claim_completion() {
                return false;
            }
            runtime.disarm_wake_grace();
            runtime.end_wait(WaitOutcome::Failed, tx).await;
            flush_subagent_text(text, tx).await;
            finish_open_children(runtime, SubagentStatus::Failed, tx).await;
            runtime.monitor.finish();
            runtime.clear_streamed();
            true
        }
        _ => false,
    };
    let _ = tx.send(event).await;
    if terminal {
        // Both completed and failed/auth terminals share the same post-terminal transition so a
        // live stream can keep watching live background jobs after any terminal event.
        runtime.mark_completed();
    }
    terminal
}

/// Projects one child session's `form.created` frame onto the parent stream as a child question.
///
/// The child form names its session inside the form payload, so without this projection it would
/// be dropped as a foreign-session frame and the child would wait for an answer that never comes.
async fn ingest_child_form(
    runtime: &TurnRuntime,
    child_session: &str,
    request_id: String,
    request: ApprovalRequest,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) -> bool {
    if runtime.subagents(|tracker| tracker.accepts_approval(child_session)) {
        runtime.record_form(&request_id, protocol::form_fields(&request.payload));
        runtime.record_approval_session(&request_id, child_session);
        runtime.monitor.pause();
        let _ = tx
            .send(NormalizedAgentEvent::ChildApprovalRequested {
                subagent_id: child_session.to_owned(),
                request_id,
                kind: ApprovalKind::UserInputQuestion,
                request,
            })
            .await;
    }
    false
}

/// Projects one frame of a known child session onto the parent stream.
async fn ingest_child(
    runtime: &Arc<TurnRuntime>,
    child_session: &str,
    frame: &Value,
    text: &mut TextBuffer,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) -> bool {
    if protocol::is_execution_started(frame, child_session) {
        // A child that starts another execution is live again: it may outlive the parent's
        // execution and keeps the turn open instead of falling into the wake grace. A follow-up
        // round reopens a run that already reported its terminal state.
        if let Some(started) = runtime.subagents(|tracker| tracker.mark_started(child_session)) {
            let _ = tx
                .send(NormalizedAgentEvent::SubagentStarted {
                    subagent_id: started.subagent_id,
                    parent_tool_call_id: started.parent_tool_call_id,
                    title: started.title,
                    prompt: started.prompt,
                    capabilities: subagent_capabilities(),
                })
                .await;
        }
        runtime.sync_wait(tx, WaitOutcome::Completed).await;
        runtime.disarm_wake_grace();
        return false;
    }
    if let Some((tool_id, tool_name)) = protocol::tool_started_name(frame, child_session) {
        runtime.subagents(|tracker| tracker.record_tool_name(tool_id, tool_name));
    }
    let known_tool_name = frame
        .get("data")
        .and_then(|data| data.get("id"))
        .and_then(Value::as_str)
        .and_then(|id| runtime.subagents(|tracker| tracker.tool_name(id)));
    if let Some(item) =
        protocol::child_item_with_tool_name(frame, child_session, known_tool_name.as_deref())
    {
        if runtime.subagents(|tracker| tracker.accepts_items(child_session)) {
            runtime.monitor.set_stage(match item.kind {
                SubagentItemKind::Reasoning => ActivityStage::Reasoning,
                SubagentItemKind::Tool => ActivityStage::ToolRunning,
                SubagentItemKind::Message | SubagentItemKind::User | SubagentItemKind::Unknown => {
                    ActivityStage::Streaming
                }
            });
            if item.kind == SubagentItemKind::Tool {
                // A tool item is one complete evidence row, so buffered text is published first to
                // keep the provider order the parent stream already observed.
                flush_subagent_text(text, tx).await;
                let _ = tx
                    .send(NormalizedAgentEvent::SubagentItem {
                        subagent_id: child_session.to_owned(),
                        kind: item.kind,
                        text: item.text,
                        blob_sha256: None,
                    })
                    .await;
            } else {
                if let Some(batch) = text.push(child_session, item.kind, &item.text) {
                    publish_subagent_text(tx, batch).await;
                }
                if let Some(batch) = text.take_full() {
                    publish_subagent_text(tx, batch).await;
                }
            }
        }
        return false;
    }
    if let Some((request_id, request)) = protocol::child_permission(frame, child_session) {
        if runtime.subagents(|tracker| tracker.accepts_approval(child_session)) {
            flush_subagent_text(text, tx).await;
            runtime.record_approval_session(&request_id, child_session);
            runtime.monitor.pause();
            let _ = tx
                .send(NormalizedAgentEvent::ChildApprovalRequested {
                    subagent_id: child_session.to_owned(),
                    request_id,
                    kind: ApprovalKind::ToolApproval,
                    request,
                })
                .await;
        }
        return false;
    }
    if let Some(terminal) = protocol::child_terminal(frame, child_session) {
        flush_subagent_text(text, tx).await;
        runtime.subagents(|tracker| tracker.mark_ended(child_session));
        if let Some(finished) = runtime.subagents(|tracker| {
            tracker.finish_ended(
                child_session,
                terminal.status,
                terminal.result_preview,
                terminal.error_code,
            )
        }) {
            publish_finished(tx, finished).await;
        }
        runtime.sync_wait(tx, WaitOutcome::Completed).await;
        // The last child ended while the parent was already idle: the provider is about to wake
        // the parent, so a grace window covers a wake that arrives after this frame.
        runtime.arm_wake_grace(tx);
    }
    false
}

/// Publishes the single completion of one turn and closes its remaining child runs.
///
/// The parent-success path and the wake grace use the same sequence, so either ending publishes the
/// provider title and exactly one `TurnCompleted` with the tokens last seen on the stream.
async fn publish_turn_completed(
    runtime: &TurnRuntime,
    session_id: &str,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    runtime.end_wait(WaitOutcome::Completed, tx).await;
    finish_open_children(runtime, SubagentStatus::Completed, tx).await;
    runtime.monitor.finish();
    runtime.clear_streamed();
    publish_session_title(&runtime.client, &runtime.endpoint, session_id, tx).await;
    let _ = tx
        .send(NormalizedAgentEvent::TurnCompleted {
            usage: runtime.turn_usage(),
        })
        .await;
    // Wakes a reader that did not publish this completion itself (the wake grace) so it stops
    // emitting turn frames and may keep only its detached background-job watcher alive.
    runtime.mark_completed();
}

/// Completes every open child run with one terminal status.
async fn finish_open_children(
    runtime: &TurnRuntime,
    status: SubagentStatus,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    let finished = runtime.subagents(|tracker| tracker.finish_open(status));
    for child in finished {
        publish_finished(tx, child).await;
    }
}

/// Publishes one child run's terminal event.
async fn publish_finished(tx: &mpsc::Sender<NormalizedAgentEvent>, finished: FinishedChild) {
    let _ = tx
        .send(NormalizedAgentEvent::SubagentCompleted {
            subagent_id: finished.subagent_id,
            status: finished.status,
            result_preview: finished.result_preview,
            error_code: finished.error_code,
        })
        .await;
}

/// Capability bits a native OpenCode child session supports.
fn subagent_capabilities() -> SubagentCapabilities {
    SubagentCapabilities {
        native_child_events: true,
        steer: true,
        cancel: true,
        child_approval: true,
        session_fork: false,
    }
}

/// Whether the current silence has outlived the active stage's budget.
///
/// The staged budgets guard the parent's own executions only. While the parent's execution already
/// succeeded and a delegated child session is still live, the parent legitimately stays silent
/// until that child wakes it, so no stage expires. A stage without a budget (a pending human
/// decision) never expires either.
fn silence_failure(
    stage: ActivityStage,
    idle_for: Duration,
    awaiting_wake: bool,
    timeouts: &WatchdogTimeouts,
) -> Option<ActivityStage> {
    if awaiting_wake {
        return None;
    }
    let limit = timeouts.for_stage(stage)?;
    (idle_for >= limit).then_some(stage)
}

/// Fails a turn whose stream stayed silent past the current stage's budget.
///
/// Only this turn is failed: its reader is aborted and the shared server keeps serving sibling and
/// later turns, which is why no process is terminated here. The provider execution itself is
/// interrupted, because a session left running after a timed-out turn ignores every later prompt
/// and turns each of them into another timeout.
fn spawn_turn_watchdog(
    runtime: Arc<TurnRuntime>,
    timeouts: WatchdogTimeouts,
    tx: mpsc::Sender<NormalizedAgentEvent>,
    pending_interrupts: Arc<Mutex<HashSet<String>>>,
) {
    tokio::spawn(async move {
        let shortest = timeouts
            .streaming
            .min(timeouts.reasoning)
            .min(timeouts.tool_running);
        let tick = std::cmp::max(shortest / 4, Duration::from_millis(10));
        loop {
            tokio::time::sleep(tick).await;
            let monitor = &runtime.monitor;
            if monitor.is_finished() || monitor.is_cancelled() {
                return;
            }
            let (wait_expired, error_code, message) = if let Some(lease) = monitor.wait_lease() {
                // A live wait lease suspends the stage silence budgets; only its absolute deadline
                // fails it, with its own error code.
                if Instant::now() < lease.deadline {
                    continue;
                }
                (
                    true,
                    "background_wait_timeout".to_owned(),
                    sanitize_provider_message(&format!(
                        "opencode background wait exceeded its {} ms deadline",
                        runtime.wait_timeout.as_millis()
                    )),
                )
            } else {
                let stage = monitor.stage();
                let Some(stage) = silence_failure(stage, monitor.idle_for(), false, &timeouts)
                else {
                    continue;
                };
                let Some(limit) = timeouts.for_stage(stage) else {
                    continue;
                };
                (
                    false,
                    stage.timeout_error_code().to_owned(),
                    sanitize_provider_message(&format!(
                        "opencode produced no output for {} ms",
                        limit.as_millis()
                    )),
                )
            };
            if !runtime.claim_completion() {
                return;
            }
            monitor.finish();
            runtime.clear_streamed();
            let outcome = if wait_expired {
                WaitOutcome::Expired
            } else {
                WaitOutcome::Failed
            };
            runtime.end_wait(outcome, &tx).await;
            let _ = tx
                .send(NormalizedAgentEvent::TurnFailed {
                    error_code,
                    message,
                })
                .await;
            if runtime.has_live_jobs() {
                // Keep the reader alive so its detached watcher can observe the live jobs; it
                // wakes through `completion_notify` and stops reading turn frames.
                runtime.mark_completed();
            } else if let Some(abort) = runtime.abort.lock_or_recover().take() {
                abort.abort();
            }
            if let Some(session) = runtime.session.clone()
                && let Some(response) = interrupt_session_best_effort(
                    &runtime.client,
                    &runtime.endpoint,
                    &session,
                    "watchdog interrupt",
                )
                .await
                && protocol::interrupt_acknowledged(&response)
            {
                // The interrupt's own trailing frame may reach the next turn's stream, so the
                // session is remembered exactly as an operator cancel remembers it.
                pending_interrupts.lock_or_recover().insert(session);
            }
            return;
        }
    });
}

/// Completes a turn whose event stream ended before the provider reported a terminal event.
///
/// The persisted session history is authoritative: only its not-yet-streamed suffix is published,
/// and the turn completes with the last token accounting seen on the stream. A turn the watchdog
/// already failed is left alone so it never reports two terminal events.
async fn reconcile(
    client: &reqwest::Client,
    endpoint: &ServerEndpoint,
    runtime: &TurnRuntime,
    session_id: &str,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    if runtime.monitor.is_finished() {
        return;
    }
    let path = format!("/api/session/{session_id}/message");
    let request = authorized(client, endpoint, reqwest::Method::GET, &path);
    let recovered = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let response = request.send().await.ok()?;
        let response = response.error_for_status().ok()?;
        let text = response.text().await.ok()?;
        serde_json::from_str::<Value>(&text).ok()
    })
    .await
    .ok()
    .flatten();
    if let Some(response) = recovered
        && let Some(final_text) = protocol::last_assistant_text(&response)
        && let Some(suffix) = protocol::unstreamed_suffix(&runtime.streamed(), &final_text)
    {
        let _ = tx
            .send(NormalizedAgentEvent::TextDelta {
                text: suffix,
                segment_id: None,
            })
            .await;
    }
    runtime.end_wait(WaitOutcome::Completed, tx).await;
    runtime.monitor.finish();
    runtime.clear_streamed();
    // The provider may generate its title just after the turn stream closes, so the session is
    // read again here before the turn completes.
    publish_session_title(client, endpoint, session_id, tx).await;
    let _ = tx
        .send(NormalizedAgentEvent::TurnCompleted {
            usage: runtime.turn_usage(),
        })
        .await;
    runtime.mark_completed();
}

/// Reads the provider session title and publishes it when the server reports one.
///
/// The rename frame can arrive after the turn stream closed, so the turn end re-reads the session.
/// This is best effort: an HTTP or parse failure publishes nothing, and the read is bounded by a
/// short title timeout, so it can neither fail the turn nor noticeably delay its completion.
async fn publish_session_title(
    client: &reqwest::Client,
    endpoint: &ServerEndpoint,
    session_id: &str,
    tx: &mpsc::Sender<NormalizedAgentEvent>,
) {
    let path = format!("/api/session/{session_id}");
    let request = authorized(client, endpoint, reqwest::Method::GET, &path);
    let title = tokio::time::timeout(TITLE_TIMEOUT, async {
        let response = request.send().await.ok()?;
        let response = response.error_for_status().ok()?;
        let text = response.text().await.ok()?;
        serde_json::from_str::<Value>(&text).ok()
    })
    .await
    .ok()
    .flatten()
    .and_then(|response| protocol::session_title_of(&response));
    if let Some(title) = title {
        let _ = tx
            .send(NormalizedAgentEvent::TitleSuggested { title })
            .await;
    }
}

/// Builds one request with the server's Basic credentials.
fn authorized(
    client: &reqwest::Client,
    endpoint: &ServerEndpoint,
    method: reqwest::Method,
    path: &str,
) -> reqwest::RequestBuilder {
    let request = client.request(method, endpoint.url(path));
    match endpoint.password.as_deref() {
        Some(password) => request.basic_auth(BASIC_USER, Some(password)),
        None => request,
    }
}

/// Fails early with the matching adapter error when the server rejected the request.
async fn ensure_success(
    response: reqwest::Response,
    context: &str,
) -> Result<reqwest::Response, AdapterError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(AdapterError::AuthRequired(sanitize_provider_message(
            &format!("opencode {context} rejected the server password"),
        )));
    }
    let detail: String = response
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect();
    Err(AdapterError::Protocol(sanitize_provider_message(&format!(
        "opencode {context} failed with {status}: {detail}"
    ))))
}

/// The neutral descriptor offered when the server catalog cannot be read.
///
/// The server resolves a bare model name against its own configured provider list, so this default
/// keeps the picker usable without guessing which providers or models the operator installed.
fn fallback_model() -> ModelDescriptor {
    ModelDescriptor {
        model_id: PLACEHOLDER_MODEL_ID.to_owned(),
        display_name: "OpenCode default".to_owned(),
        reasoning_efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
        default_reasoning_effort: Some("medium".to_owned()),
    }
}

/// Percent-encodes one provider-supplied identifier for use as a single URL path segment.
///
/// Only the unreserved set stays literal, so an id carrying a separator or reserved character can
/// never change the shape of the request path.
fn encode_path_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Resolves the provider session a reply belongs to, preferring the live turn's own session.
fn session_for(runtime: &TurnRuntime, handle: &TurnHandle) -> Option<String> {
    runtime
        .session
        .clone()
        .or_else(|| handle.provider_session_id.clone())
}

fn normalize_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_message::MAX_PROVIDER_MESSAGE_BYTES;
    use braid_protocol::domain::{InteractionMode, UserMessage};
    use std::future::Future;
    use std::pin::Pin;

    #[test]
    fn silence_is_ignored_while_a_child_session_is_live() {
        let timeouts = WatchdogTimeouts::default();
        let idle_for = timeouts.streaming;

        assert_eq!(
            silence_failure(ActivityStage::Streaming, idle_for, true, &timeouts),
            None,
            "a parent waiting on a live child must not fail its silence budget"
        );
        assert_eq!(
            silence_failure(ActivityStage::Streaming, idle_for, false, &timeouts),
            Some(ActivityStage::Streaming),
            "the same silence expires while the parent is on its own"
        );
    }

    struct RecordingBrowserProvider {
        calls: Arc<Mutex<Vec<Option<String>>>>,
    }

    impl browser_mcp::BrowserMcpProvider for RecordingBrowserProvider {
        fn issue_access<'a>(
            &'a self,
            binding: &'a BrowserMcpBinding,
        ) -> Pin<Box<dyn Future<Output = Option<BrowserMcpAccess>> + Send + 'a>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push(binding.thread_id.clone());
                Some(BrowserMcpAccess {
                    base_url: "http://127.0.0.1:7420".to_owned(),
                    token: "recording-token".to_owned(),
                    actor: binding.actor.clone(),
                    project_id: None,
                    thread_id: binding.thread_id.clone(),
                    subagent_id: None,
                    restricted_browser_only: false,
                    session_ids: Vec::new(),
                    expires_at_ms: None,
                })
            })
        }
    }

    fn browser_test_context(lightweight: bool) -> TurnContext {
        TurnContext {
            thread_id: if lightweight {
                "braid-lightweight-1".to_owned()
            } else {
                "thread-real".to_owned()
            },
            turn_id: "turn".to_owned(),
            provider_session_id: None,
            user_message: UserMessage {
                text: "name it".to_owned(),
                attachments: Vec::new(),
            },
            model: PLACEHOLDER_MODEL_ID.to_owned(),
            reasoning_effort: None,
            permission_mode: PermissionMode::Supervised,
            interaction_mode: InteractionMode::Normal,
            cwd: std::env::temp_dir(),
            env: Vec::new(),
            resolved_attachments: Vec::new(),
            session_instructions: None,
            agent_team_leaf: false,
            agent_team_run_id: None,
            agent_team_depth: 0,
            agent_team_can_delegate: false,
            agent_team_max_child_depth: 0,
            lightweight,
        }
    }

    #[tokio::test]
    async fn lightweight_browser_access_is_disabled_before_resolving_a_token() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        browser_mcp::install_provider(Arc::new(RecordingBrowserProvider {
            calls: Arc::clone(&calls),
        }));
        let adapter = OpenCodeAdapter::new();
        let lightweight = adapter
            .browser_access_for_turn(Some(&browser_test_context(true)))
            .await;
        let lightweight_calls = calls.lock().unwrap().clone();
        let real = adapter
            .browser_access_for_turn(Some(&browser_test_context(false)))
            .await;
        let real_calls = calls.lock().unwrap().clone();
        browser_mcp::clear_provider();

        assert_eq!(lightweight, (false, None));
        assert!(
            lightweight_calls.is_empty(),
            "lightweight turns must not resolve browser access: {lightweight_calls:?}"
        );
        assert!(!real.0);
        assert!(real.1.is_some());
        assert_eq!(real_calls, vec![Some("thread-real".to_owned())]);
    }

    fn test_runtime() -> Arc<TurnRuntime> {
        Arc::new(TurnRuntime {
            turn_id: "turn".to_owned(),
            endpoint: Arc::new(ServerEndpoint {
                base_url: "http://127.0.0.1".to_owned(),
                password: None,
            }),
            session: Some("session".to_owned()),
            monitor: Arc::new(ActivityMonitor::new()),
            streamed_text: Mutex::new(String::new()),
            last_usage: Mutex::new(None),
            usage_baseline: Mutex::new(TurnUsage::default()),
            session_usages: Arc::new(Mutex::new(HashMap::new())),
            step_usage: Mutex::new(None),
            step_clock: Mutex::new(StepClock::default()),
            form_fields: Mutex::new(HashMap::new()),
            subagents: Mutex::new(SubagentTracker::default()),
            jobs: Mutex::new(HashSet::new()),
            job_registry: Arc::new(Mutex::new(HashMap::new())),
            job_wake: Notify::new(),
            completed: AtomicBool::new(false),
            completion_notify: Notify::new(),
            approval_sessions: Mutex::new(HashMap::new()),
            abort: Mutex::new(None),
            client: reqwest::Client::new(),
            parent_idle: AtomicBool::new(false),
            wake_generation: AtomicU64::new(0),
            wake_grace: Mutex::new(None),
            completion_claimed: AtomicBool::new(false),
            last_own_frame: Mutex::new(Instant::now()),
            wait_timeout: DEFAULT_BACKGROUND_WAIT_TIMEOUT,
            wait_serial: AtomicU64::new(0),
            wake_pending: Arc::new(Mutex::new(HashMap::new())),
            wake_serial: Arc::new(AtomicU64::new(0)),
            wait: Mutex::new(None),
            model: String::new(),
            owned_server: Mutex::new(None),
            context_windows: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    #[test]
    fn streamed_text_is_bounded_and_consumed_once() {
        let runtime = test_runtime();
        let chunk = "é".repeat(MAX_STREAMED_TEXT_BYTES);
        runtime.record_streamed(&chunk);
        runtime.record_streamed("trailing");
        let streamed = runtime.streamed();
        assert!(streamed.len() <= MAX_STREAMED_TEXT_BYTES);
        assert!(!streamed.is_empty());
        assert!(
            runtime.streamed().is_empty(),
            "the streamed prefix is cleared once consumed by reconciliation"
        );

        runtime.record_streamed("more");
        runtime.clear_streamed();
        assert!(runtime.streamed().is_empty());
    }

    #[test]
    fn subagent_tracker_caps_its_collections_and_prunes_finished_children() {
        let mut tracker = SubagentTracker::default();
        for index in 0..(MAX_TRACKED_TOOL_NAMES * 3) {
            tracker.record_tool_name(format!("tool-{index}"), "task".to_owned());
        }
        assert!(tracker.tool_names.len() <= MAX_TRACKED_TOOL_NAMES);

        for index in 0..(MAX_PENDING_LAUNCHES * 3) {
            tracker.record_launch(protocol::PendingLaunch {
                tool_call_id: format!("call-{index}"),
                title: "task".to_owned(),
                prompt: "prompt".to_owned(),
            });
        }
        assert_eq!(tracker.launches.len(), MAX_PENDING_LAUNCHES);

        for index in 0..(MAX_TRACKED_CHILDREN * 3) {
            tracker.start_child(&format!("child-{index}"), "child");
        }
        assert!(tracker.children.len() <= MAX_TRACKED_CHILDREN);

        let mut finished = SubagentTracker::default();
        for index in 0..200 {
            let session = format!("finished-{index}");
            finished.start_child(&session, "child");
            assert!(
                finished
                    .finish(&session, SubagentStatus::Completed, None, None)
                    .is_some()
            );
            assert!(finished.children.len() <= MAX_RETAINED_FINISHED_CHILDREN);
        }
    }

    #[test]
    fn turn_table_evicts_completed_turns_past_capacity() {
        let table = TurnTable::default();
        for index in 0..200 {
            let runtime = test_runtime();
            runtime.monitor.finish();
            table.insert(format!("turn-{index}"), runtime);
        }
        let len = table.turns.lock_or_recover().len();
        assert!(len <= MAX_TRACKED_TURNS);
        assert!(table.get("turn-0").is_none());
        assert!(table.get("turn-199").is_some());

        table.clear();
        let len = table.turns.lock_or_recover().len();
        assert_eq!(len, 0);
    }

    #[test]
    fn a_stage_without_a_budget_never_expires() {
        let timeouts = WatchdogTimeouts::default();

        assert_eq!(
            timeouts.for_stage(ActivityStage::WaitingApproval),
            None,
            "a pending human decision has no silence budget"
        );
        assert_eq!(
            silence_failure(
                ActivityStage::WaitingApproval,
                Duration::from_secs(86_400),
                false,
                &timeouts
            ),
            None
        );
    }

    #[test]
    fn provider_messages_are_redacted_and_bounded() {
        let token = "0123456789abcdef".repeat(4);
        let message = format!("server rejected api_key={token}");
        let sanitized = sanitize_provider_message(&message);
        assert!(!sanitized.contains(&token), "{sanitized}");
        assert!(sanitized.contains("[redacted]"), "{sanitized}");

        let long = "é".repeat(MAX_PROVIDER_MESSAGE_BYTES);
        let bounded = sanitize_provider_message(&long);
        assert!(bounded.len() <= MAX_PROVIDER_MESSAGE_BYTES);
        assert!(!bounded.is_empty());
    }
}
