//! Event fan-out and gap-free thread subscription for a running host.
//!
//! Every committed and transient event is broadcast on a raw channel shared by every connected
//! client, while the host-wide summary kinds ride a second channel so a flood of streaming deltas
//! can never evict a summary frame. Each thread keeps at most one in-flight [`ActiveTurnBuffer`].
//! A subscription attaches its receiver before it reads the committed watermark, the hot snapshot
//! and the mirrored pending approvals; anything that arrives between those reads is deduplicated
//! against the snapshot, which is what makes a mid-stream reconnect exact instead of approximate.

use crate::sync::MutexRecovery;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use braid_protocol::domain::{ActionApproval, Approval, ServerEvent};
use braid_protocol::rpc::{EventEnvelope, TurnHotSnapshot};
use sqlx::AssertSqlSafe;
use tokio::sync::{Mutex as AsyncMutex, broadcast};

use crate::error::CoreError;
use crate::runtime::hot_buffer::ActiveTurnBuffer;
use crate::storage::{APPROVAL_COLUMNS, Storage, ThreadSubscriptionSnapshot, approval_from_row};

/// Broadcast capacity used by [`EventBus::new`].
///
/// A slow client that falls further behind than this observes `Lagged` and resynchronises from its
/// own last committed sequence, so the capacity trades memory for how rarely that happens.
const DEFAULT_CAPACITY: usize = 4096;

/// A shared handle to one thread's in-flight buffer.
pub type BufferHandle = Arc<AsyncMutex<ActiveTurnBuffer>>;

/// Read side a subscription needs from persistent storage.
///
/// The event bus deliberately depends on this narrow contract instead of a concrete storage type:
/// the durable reads needed for Subscribe-Before-Snapshot belong to the persistence layer, and the
/// bus only sequences them against the live receiver.
#[async_trait]
pub trait StreamSnapshotReader: Send + Sync {
    /// Highest committed sequence of a thread's stream.
    async fn committed_seq(&self, thread_id: &str) -> Result<i64, CoreError>;

    /// Committed events of `stream_id` with `after_seq < seq <= upto_seq`.
    async fn events_after(
        &self,
        stream_id: &str,
        after_seq: i64,
        upto_seq: i64,
    ) -> Result<Vec<EventEnvelope>, CoreError>;

    /// Approvals of a thread that are still waiting for a decision.
    async fn list_pending_approvals(&self, thread_id: &str) -> Result<Vec<Approval>, CoreError>;

    /// Retention floor below which committed events may have been pruned.
    ///
    /// Readers that do not persist an event log keep the default `0`, meaning no gap is possible.
    async fn min_retained_seq(&self) -> Result<i64, CoreError> {
        Ok(0)
    }
}

/// Event types a bounded web subscription skips when it replays from the start of a thread.
///
/// `thread.subscribe` already returns the authoritative `turns`, `subagents`, `background_tasks`
/// and hot snapshot plus the per-run `subagent_history` read, so replaying the streaming noise of
/// every past child run or task update would only inflate one response. Lightweight metadata such
/// as `thread_created`, `turn_started` and `activity` still replays.
const STREAMING_NOISE_EVENT_TYPES: &[&str] =
    &["subagent_delta", "tool_progress", "background_task_updated"];

/// The durable stream every thread writes its events to.
pub fn thread_stream_id(thread_id: &str) -> String {
    format!("thread:{thread_id}")
}

/// Mutable in-memory state of the bus.
///
/// Every field shares one lock so a subscription observes the committed watermark, the hot
/// snapshot and the per-thread pending-approval mirror as a single consistent state. No async work
/// ever runs while the lock is held.
#[derive(Default)]
struct BusState {
    committed: HashMap<String, i64>,
    buffers: HashMap<String, BufferHandle>,
    pending_approvals: HashMap<String, Vec<Approval>>,
}

/// Fan-out point for committed and transient events.
///
/// [`EventBus::subscribe_raw`] listeners and thread subscriptions read every event from the raw
/// channel, while [`EventBus::open_global_subscription`] reads only the host-wide summary kinds
/// from a separate channel so streaming deltas cannot evict a summary frame.
#[derive(Clone)]
pub struct EventBus {
    sender: broadcast::Sender<EventEnvelope>,
    summary_sender: broadcast::Sender<EventEnvelope>,
    state: Arc<Mutex<BusState>>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// Create a bus with the default broadcast capacity.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    /// Create a bus with an explicit broadcast capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        let (sender, _receiver) = broadcast::channel(capacity.max(1));
        let (summary_sender, _summary_receiver) = broadcast::channel(capacity.max(1));
        Self {
            sender,
            summary_sender,
            state: Arc::new(Mutex::new(BusState::default())),
        }
    }

    /// Attach a raw receiver to the live stream.
    ///
    /// Subscribers call this before reading any snapshot so no frame published during the read can
    /// be missed.
    pub fn subscribe_raw(&self) -> broadcast::Receiver<EventEnvelope> {
        self.sender.subscribe()
    }

    /// Publish an event to every current subscriber; publishing with none is not an error.
    ///
    /// A notifiable observation event without an explicit identifier gains its stable
    /// [`crate::runtime::hooks::notification_hook_event_id`] here, so every broadcast copy of the
    /// same event (thread, global or workspace fan-out) carries the same deduplication key. A
    /// summary kind is also published on the summary channel, so a global subscription keeps
    /// every summary frame even when streaming deltas overflow the raw channel.
    pub fn broadcast(&self, mut envelope: EventEnvelope) {
        if envelope.hook_event_id.is_none() {
            envelope.hook_event_id =
                crate::runtime::hooks::notification_hook_event_id(&envelope.event, envelope.seq);
        }
        if is_summary_event(&envelope.event) {
            let _ = self.summary_sender.send(envelope.clone());
        }
        let _ = self.sender.send(envelope);
    }

    /// Announce that files changed in a workspace without persisting anything.
    ///
    /// The frame goes only to the streams of threads that live in that workspace, and it carries
    /// `seq = 0` so a subscriber that resynchronises from its committed watermark never mistakes
    /// the transient notification for a durable gap.
    pub fn publish_workspace_files_changed(&self, workspace_id: &str, thread_ids: &[String]) {
        for thread_id in thread_ids {
            self.broadcast(EventEnvelope {
                seq: 0,
                stream_id: thread_stream_id(thread_id),
                event: ServerEvent::WorkspaceFilesChanged {
                    workspace_id: workspace_id.to_owned(),
                },
                hook_event_id: None,
            });
        }
    }

    /// Broadcast the plugin runtime revision change to every subscriber.
    ///
    /// The frame carries `seq = 0` because plugin state is host-scoped and never persisted as a
    /// thread event; a subscriber that resynchronises from its committed watermark never mistakes
    /// it for a durable gap.
    pub fn publish_plugins_changed(&self, revision: u64, reason: impl Into<String>) {
        self.broadcast(EventEnvelope {
            seq: 0,
            stream_id: "host:plugins".to_owned(),
            event: ServerEvent::PluginsChanged {
                revision,
                reason: reason.into(),
            },
            hook_event_id: None,
        });
    }

    /// Publish a workspace-scoped event to the streams of the threads that live there.
    ///
    /// A workspace without threads still publishes once on a synthetic workspace stream so a host
    /// observing the raw stream sees a lifecycle change it has no thread to attach it to.
    pub fn publish_workspace_event(
        &self,
        workspace_id: &str,
        thread_ids: &[String],
        event: ServerEvent,
    ) {
        if thread_ids.is_empty() {
            self.broadcast(EventEnvelope {
                seq: 0,
                stream_id: format!("workspace:{workspace_id}"),
                event,
                hook_event_id: None,
            });
            return;
        }
        for thread_id in thread_ids {
            self.broadcast(EventEnvelope {
                seq: 0,
                stream_id: thread_stream_id(thread_id),
                event: event.clone(),
                hook_event_id: None,
            });
        }
    }

    /// Record the highest committed sequence observed for a thread.
    ///
    /// The watermark only moves forward, so a late report of an older sequence cannot roll it back.
    pub fn set_committed_seq(&self, thread_id: &str, seq: i64) {
        let mut state = self.state();
        let entry = state.committed.entry(thread_id.to_owned()).or_insert(seq);
        if seq > *entry {
            *entry = seq;
        }
    }

    /// Highest committed sequence known for a thread, or `0` when it has none.
    pub fn committed_seq(&self, thread_id: &str) -> i64 {
        self.state()
            .committed
            .get(thread_id)
            .copied()
            .unwrap_or_default()
    }

    /// Register the in-flight buffer of a thread.
    ///
    /// Registration must happen while the caller still owns the buffer exclusively, which is the
    /// case right after construction; a buffer that is already locked is not registered and the
    /// attempt is reported.
    pub fn register_buffer(&self, buffer: BufferHandle) {
        let Ok(guard) = buffer.try_lock() else {
            tracing::warn!("hot buffer registration skipped: buffer is already borrowed");
            return;
        };
        let thread_id = guard.thread_id().to_owned();
        drop(guard);
        self.state().buffers.insert(thread_id, buffer);
    }

    /// Buffer currently registered for a thread.
    pub fn buffer_for(&self, thread_id: &str) -> Option<BufferHandle> {
        self.state().buffers.get(thread_id).cloned()
    }

    /// Drop the buffer registered for a thread.
    pub fn remove_buffer(&self, thread_id: &str) {
        self.state().buffers.remove(thread_id);
    }

    /// Mirror a newly pending approval so a subscription can list it without touching storage.
    ///
    /// The orchestrator, as the single writer, calls this only after the approval row committed; a
    /// repeat of the same approval identifier replaces the mirrored value rather than duplicating
    /// it.
    pub fn insert_pending_approval(&self, approval: &Approval) {
        let mut state = self.state();
        let entries = state
            .pending_approvals
            .entry(approval.thread_id.clone())
            .or_default();
        match entries
            .iter_mut()
            .find(|existing| existing.approval_id == approval.approval_id)
        {
            Some(existing) => *existing = approval.clone(),
            None => entries.push(approval.clone()),
        }
    }

    /// Forget approvals of a thread that are no longer pending.
    ///
    /// Removal is synchronous and happens before a terminal transition releases the turn, so a
    /// subscription that opens afterwards can never see an approval the runtime has already
    /// cancelled or resolved.
    pub fn remove_pending_approvals(&self, thread_id: &str, approval_ids: &[String]) {
        if approval_ids.is_empty() {
            return;
        }
        let mut state = self.state();
        let empty = {
            let Some(entries) = state.pending_approvals.get_mut(thread_id) else {
                return;
            };
            entries.retain(|approval| !approval_ids.contains(&approval.approval_id));
            entries.is_empty()
        };
        if empty {
            state.pending_approvals.remove(thread_id);
        }
    }

    /// Approvals mirrored as pending for a thread.
    pub fn pending_approvals(&self, thread_id: &str) -> Vec<Approval> {
        self.state()
            .pending_approvals
            .get(thread_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Replace the whole pending-approval mirror from the durable pending set, grouped by thread.
    ///
    /// Startup reconciliation calls this only after its transaction committed and its cancellation
    /// events were broadcast, so an approval it cancelled can never re-enter the mirror. The
    /// database read happens before the lock is taken.
    pub async fn warm_pending_approvals(&self, storage: &Storage) -> Result<(), CoreError> {
        let sql = format!(
            "SELECT {APPROVAL_COLUMNS} FROM proj_approvals WHERE status = 'pending' \
             ORDER BY created_at, approval_id"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .fetch_all(storage.read_pool())
            .await?;
        let mut mirror: HashMap<String, Vec<Approval>> = HashMap::new();
        for row in &rows {
            let approval = approval_from_row(row)?;
            mirror
                .entry(approval.thread_id.clone())
                .or_default()
                .push(approval);
        }
        self.state().pending_approvals = mirror;
        Ok(())
    }

    /// Non-blocking snapshot of a thread's hot buffer.
    ///
    /// Returns `None` when no buffer is registered or the buffer is being written right now; a
    /// subscription takes its authoritative snapshot through [`EventBus::open_subscription`],
    /// which can wait for the write to finish.
    pub fn hot_snapshot(&self, thread_id: &str) -> Option<TurnHotSnapshot> {
        let buffer = self.buffer_for(thread_id)?;
        let guard = buffer.try_lock().ok()?;
        Some(guard.snapshot())
    }

    /// Open a subscription that cannot miss or duplicate a frame.
    ///
    /// Order matters: the receiver attaches first, the durable watermark is read outside every
    /// lock, then the hot buffer is borrowed and the watermark, hot snapshot and pending approvals
    /// are read in one in-memory critical section. Finally the committed events after `last_seq`
    /// are loaded. Frames published during those reads stay queued on the receiver and are filtered
    /// by [`Subscription::should_deliver`].
    pub async fn open_subscription<S>(
        &self,
        storage: &S,
        thread_id: &str,
        last_seq: i64,
    ) -> Result<Subscription, CoreError>
    where
        S: StreamSnapshotReader + ?Sized,
    {
        let (rx, committed_seq, hot, approvals) =
            self.attach_and_snapshot(storage, thread_id).await?;
        let replay = storage
            .events_after(&thread_stream_id(thread_id), last_seq, committed_seq)
            .await?;
        let replay_truncated = last_seq > 0 && last_seq < storage.min_retained_seq().await?;
        Ok(Subscription {
            thread_id: thread_id.to_owned(),
            rx,
            committed_seq,
            hot,
            approvals,
            replay,
            replay_truncated,
        })
    }

    /// Open a subscription whose replay is bounded to the newest `max_replay` events.
    ///
    /// The attach-before-read order is unchanged; only the durable replay read is windowed, so a
    /// thread with a long history answers with its newest events instead of the whole stream. With
    /// `skip_streaming_noise` the child-run deltas and tool progress a snapshot already covers are
    /// excluded from the replay, and [`Subscription::replay_truncated`] reports a dropped window.
    pub async fn open_subscription_bounded(
        &self,
        storage: &Storage,
        thread_id: &str,
        last_seq: i64,
        max_replay: usize,
        skip_streaming_noise: bool,
    ) -> Result<Subscription, CoreError> {
        let exclude: &[&str] = if skip_streaming_noise {
            STREAMING_NOISE_EVENT_TYPES
        } else {
            &[]
        };
        let (rx, committed_seq, hot, approvals) =
            self.attach_and_snapshot(storage, thread_id).await?;
        let (replay, replay_truncated) = storage
            .events_after_bounded(
                &thread_stream_id(thread_id),
                last_seq,
                committed_seq,
                max_replay,
                exclude,
            )
            .await?;
        Ok(Subscription {
            thread_id: thread_id.to_owned(),
            rx,
            committed_seq,
            hot,
            approvals,
            replay,
            replay_truncated,
        })
    }

    /// Open a bounded subscription and its durable snapshot inside one read transaction.
    ///
    /// The live receiver attaches before the read-only transaction starts, preserving the
    /// attach-before-read order; the transaction then reads the thread header, paged turns,
    /// queued turns, approvals, action approvals, attachments, subagents, background tasks,
    /// activities, committed watermark and bounded replay from one consistent WAL snapshot. The hot
    /// buffer and in-memory approval mirror are consulted afterwards in the same order as
    /// [`EventBus::open_subscription_bounded`], and the snapshot's replay is moved into the
    /// subscription so the caller receives both without copying event payloads.
    pub async fn open_subscription_bounded_snapshot(
        &self,
        storage: &Storage,
        thread_id: &str,
        last_seq: i64,
        max_replay: usize,
        skip_streaming_noise: bool,
        turn_limit: Option<u32>,
    ) -> Result<(Subscription, ThreadSubscriptionSnapshot), CoreError> {
        let exclude: &[&str] = if skip_streaming_noise {
            STREAMING_NOISE_EVENT_TYPES
        } else {
            &[]
        };
        let rx = self.subscribe_raw();
        let mut snapshot = storage
            .read_thread_subscription_snapshot(thread_id, turn_limit, last_seq, max_replay, exclude)
            .await?;
        let buffer = self.state().buffers.get(thread_id).cloned();
        let hot_guard = match &buffer {
            Some(buffer) => Some(buffer.lock().await),
            None => None,
        };
        let replay_truncated = snapshot.replay_truncated;
        let (hot, approvals) = {
            let mut state = self.state();
            let known = state.committed.get(thread_id).copied().unwrap_or_default();
            if snapshot.committed_seq > known {
                state
                    .committed
                    .insert(thread_id.to_owned(), snapshot.committed_seq);
            }
            let hot = hot_guard.as_ref().map(|guard| guard.snapshot());
            let approvals = state
                .pending_approvals
                .get(thread_id)
                .cloned()
                .unwrap_or_default();
            (hot, approvals)
        };
        drop(hot_guard);
        let replay = std::mem::take(&mut snapshot.replay);
        let subscription = Subscription {
            thread_id: thread_id.to_owned(),
            rx,
            // The receiver attached before the snapshot transaction started, so any frame committed
            // after the snapshot's read view is still queued and delivered live. Bounding delivery
            // by the snapshot watermark keeps `replay` and the live filter exact for the same view.
            committed_seq: snapshot.committed_seq,
            hot,
            approvals,
            replay,
            replay_truncated,
        };
        Ok((subscription, snapshot))
    }

    /// Attach a live receiver and read the watermark, hot snapshot and pending approvals as one
    /// consistent state.
    ///
    /// Every subscription shares this read order, so a frame published while the snapshot is read
    /// stays queued on the returned receiver instead of racing the snapshot it belongs to.
    async fn attach_and_snapshot<S>(
        &self,
        storage: &S,
        thread_id: &str,
    ) -> Result<
        (
            broadcast::Receiver<EventEnvelope>,
            i64,
            Option<TurnHotSnapshot>,
            Vec<Approval>,
        ),
        CoreError,
    >
    where
        S: StreamSnapshotReader + ?Sized,
    {
        let rx = self.subscribe_raw();
        let durable_seq = storage.committed_seq(thread_id).await?;
        // Waiting for the hot-buffer writer before the snapshot means the critical section below
        // contains no await, so a delta that lands afterwards stays on the live receiver instead of
        // racing the snapshot it belongs to.
        let buffer = self.state().buffers.get(thread_id).cloned();
        let hot_guard = match &buffer {
            Some(buffer) => Some(buffer.lock().await),
            None => None,
        };
        let (committed_seq, hot, approvals) = {
            let mut state = self.state();
            let committed_seq = state
                .committed
                .get(thread_id)
                .copied()
                .unwrap_or_default()
                .max(durable_seq);
            state.committed.insert(thread_id.to_owned(), committed_seq);
            let hot = hot_guard.as_ref().map(|guard| guard.snapshot());
            let approvals = state
                .pending_approvals
                .get(thread_id)
                .cloned()
                .unwrap_or_default();
            (committed_seq, hot, approvals)
        };
        drop(hot_guard);
        Ok((rx, committed_seq, hot, approvals))
    }

    /// Open a host-wide subscription to the summary stream.
    ///
    /// The receiver attaches to the summary channel before any snapshot read, so a summary
    /// published during the reads stays queued for the caller and a flood of streaming deltas on
    /// the raw channel cannot evict one. The pending approvals come from the in-memory mirror,
    /// while Quick Action approvals and auth-required threads are read from storage outside the bus
    /// lock.
    pub async fn open_global_subscription(
        &self,
        storage: &Storage,
    ) -> Result<GlobalSubscription, CoreError> {
        let rx = self.summary_sender.subscribe();
        let mut pending_approvals: Vec<Approval> = {
            let state = self.state();
            state
                .pending_approvals
                .values()
                .flatten()
                .cloned()
                .collect()
        };
        pending_approvals.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.approval_id.cmp(&right.approval_id))
        });
        let pending_action_approvals = storage.list_all_pending_action_approvals().await?;
        let auth_required_threads = storage.list_auth_required_thread_ids().await?;
        Ok(GlobalSubscription {
            rx,
            pending_approvals,
            pending_action_approvals,
            auth_required_threads,
        })
    }

    fn state(&self) -> MutexGuard<'_, BusState> {
        lock(&self.state)
    }
}

/// Everything a freshly opened subscription needs to catch a client up.
pub struct Subscription {
    /// Thread whose stream this subscription serves.
    ///
    /// It is the only stream the subscription may deliver: a frame owned by another thread is
    /// dropped outright instead of reaching the client that subscribed here.
    pub thread_id: String,
    /// Live frames published after this subscription attached.
    pub rx: broadcast::Receiver<EventEnvelope>,
    /// Highest committed sequence captured when the subscription opened.
    pub committed_seq: i64,
    /// Hot state of the thread's active turn, when one is running.
    pub hot: Option<TurnHotSnapshot>,
    /// Approvals still awaiting a decision, read from the in-memory mirror.
    pub approvals: Vec<Approval>,
    /// Committed events after the client's `last_seq`, up to `committed_seq`.
    pub replay: Vec<EventEnvelope>,
    /// Whether older committed events were dropped by a bounded replay.
    pub replay_truncated: bool,
}

impl Subscription {
    /// Whether a live frame still has to be delivered.
    ///
    /// A frame from a different thread's stream never passes. Committed frames at or below the
    /// captured watermark are already covered by `replay`, and turn deltas at or below the
    /// snapshot's transient sequence are already reflected in `hot`.
    pub fn should_deliver(&self, envelope: &EventEnvelope) -> bool {
        if envelope.stream_id != thread_stream_id(&self.thread_id) {
            return false;
        }
        if envelope.seq > 0 && envelope.seq <= self.committed_seq {
            return false;
        }
        let Some(hot) = &self.hot else {
            return true;
        };
        match &envelope.event {
            ServerEvent::TextDelta {
                turn_id, delta_seq, ..
            }
            | ServerEvent::ReasoningDelta {
                turn_id, delta_seq, ..
            } => !(turn_id == &hot.turn_id && *delta_seq <= hot.delta_seq),
            _ => true,
        }
    }
}

/// Host-wide subscription carrying the summary of cross-thread state plus live host frames.
///
/// Unlike [`Subscription`], a global subscription is not bound to one stream: it selects frames by
/// event kind so a client can keep a host-wide overview current, including host-scoped frames such
/// as remote host changes that carry no thread. Its receiver listens on the summary channel, so
/// streaming deltas on the raw channel never evict a summary frame.
pub struct GlobalSubscription {
    /// Live summary frames published after this subscription attached on the summary channel.
    pub rx: broadcast::Receiver<EventEnvelope>,
    /// Approvals still awaiting a decision across every thread, oldest first.
    pub pending_approvals: Vec<Approval>,
    /// Pending Quick Action approvals across every workspace, oldest first.
    pub pending_action_approvals: Vec<ActionApproval>,
    /// Threads currently blocked on provider authentication, ordered by identifier.
    pub auth_required_threads: Vec<String>,
}

impl GlobalSubscription {
    /// Whether a live frame belongs to the host-wide summary stream.
    ///
    /// Only host-summary events pass and the stream they were published on is irrelevant: the same
    /// kind may arrive on a thread stream or on a host- or workspace-scoped stream.
    pub fn should_deliver(&self, envelope: &EventEnvelope) -> bool {
        is_summary_event(&envelope.event)
    }
}

/// Whether an event belongs to the host-wide summary stream.
///
/// The summary kinds are the host-scoped state a client overview mirrors, so
/// [`EventBus::broadcast`] publishes them on the dedicated summary channel as well as the raw
/// channel that carries every event.
fn is_summary_event(event: &ServerEvent) -> bool {
    matches!(
        event,
        ServerEvent::ApprovalRequested { .. }
            | ServerEvent::ApprovalResolved { .. }
            | ServerEvent::ActionApprovalRequested { .. }
            | ServerEvent::ActionApprovalResolved { .. }
            | ServerEvent::AuthRequired { .. }
            | ServerEvent::ThreadUpdated { .. }
            | ServerEvent::ThreadRenamed { .. }
            | ServerEvent::ThreadDeleted { .. }
            | ServerEvent::ProjectDeleted { .. }
            | ServerEvent::WorkspaceUpdated { .. }
            | ServerEvent::PullRequestsUpdated { .. }
            | ServerEvent::TurnCompleted { .. }
            | ServerEvent::TurnUpdated { .. }
            | ServerEvent::TurnInterrupted { .. }
            | ServerEvent::BackgroundTaskUpdated { .. }
            | ServerEvent::AgentTeamWorkerUpdated { .. }
            | ServerEvent::AgentTeamGuardrailBlocked { .. }
            | ServerEvent::AgentTeamPolicyUpdated { .. }
            | ServerEvent::AgentTeamPlaybookRunUpdated { .. }
            | ServerEvent::ThreadArtifactUpdated { .. }
            | ServerEvent::ThreadArtifactDeleted { .. }
            | ServerEvent::RemoteHostsUpdated { .. }
            | ServerEvent::PluginsChanged { .. }
            | ServerEvent::ProvidersUpdated { .. }
            | ServerEvent::BrowserSpaceUpdated { .. }
            | ServerEvent::BrowserSessionUpdated { .. }
            | ServerEvent::BrowserSessionOpenedByAgent { .. }
            | ServerEvent::BrowserLeaseChanged { .. }
            | ServerEvent::BrowserApprovalRequested { .. }
            | ServerEvent::BrowserApprovalResolved { .. }
            | ServerEvent::BrowserDownloadUpdated { .. }
            | ServerEvent::BrowserRuntimeDownloadProgress { .. }
            | ServerEvent::BrowserSubagentUpdated { .. }
            | ServerEvent::BrowserSubagentStepRecorded { .. }
            | ServerEvent::BrowserAgentCursor { .. }
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock_or_recover()
}
