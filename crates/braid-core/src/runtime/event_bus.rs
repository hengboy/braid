//! Event fan-out and gap-free thread subscription for a running host.
//!
//! Committed events are broadcast on one channel shared by every connected client, and each thread
//! keeps at most one in-flight [`ActiveTurnBuffer`]. A subscription attaches its receiver before it
//! reads the committed watermark, the hot snapshot and pending approvals; anything that arrives
//! between those reads is deduplicated against the snapshot, which is what makes a mid-stream
//! reconnect exact instead of approximate.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use braid_protocol::domain::{Approval, ServerEvent};
use braid_protocol::rpc::{EventEnvelope, TurnHotSnapshot};
use tokio::sync::{Mutex as AsyncMutex, broadcast};

use crate::error::CoreError;
use crate::runtime::hot_buffer::ActiveTurnBuffer;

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
}

/// The durable stream every thread writes its events to.
pub fn thread_stream_id(thread_id: &str) -> String {
    format!("thread:{thread_id}")
}

/// Fan-out point for committed and transient events.
#[derive(Clone)]
pub struct EventBus {
    sender: broadcast::Sender<EventEnvelope>,
    committed: Arc<Mutex<HashMap<String, i64>>>,
    buffers: Arc<Mutex<HashMap<String, BufferHandle>>>,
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
        Self {
            sender,
            committed: Arc::new(Mutex::new(HashMap::new())),
            buffers: Arc::new(Mutex::new(HashMap::new())),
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
    pub fn broadcast(&self, envelope: EventEnvelope) {
        let _ = self.sender.send(envelope);
    }

    /// Record the highest committed sequence observed for a thread.
    ///
    /// The watermark only moves forward, so a late report of an older sequence cannot roll it back.
    pub fn set_committed_seq(&self, thread_id: &str, seq: i64) {
        let mut committed = self.committed();
        let entry = committed.entry(thread_id.to_owned()).or_insert(seq);
        if seq > *entry {
            *entry = seq;
        }
    }

    /// Highest committed sequence known for a thread, or `0` when it has none.
    pub fn committed_seq(&self, thread_id: &str) -> i64 {
        self.committed().get(thread_id).copied().unwrap_or_default()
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
        self.buffers().insert(thread_id, buffer);
    }

    /// Buffer currently registered for a thread.
    pub fn buffer_for(&self, thread_id: &str) -> Option<BufferHandle> {
        self.buffers().get(thread_id).cloned()
    }

    /// Drop the buffer registered for a thread.
    pub fn remove_buffer(&self, thread_id: &str) {
        self.buffers().remove(thread_id);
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
    /// Order matters: the receiver attaches first, then the committed watermark, hot snapshot and
    /// pending approvals are read, and finally the committed events after `last_seq` are loaded.
    /// Frames published during those reads stay queued on the receiver and are filtered by
    /// [`Subscription::should_deliver`].
    pub async fn open_subscription<S>(
        &self,
        storage: &S,
        thread_id: &str,
        last_seq: i64,
    ) -> Result<Subscription, CoreError>
    where
        S: StreamSnapshotReader + ?Sized,
    {
        let rx = self.subscribe_raw();
        let committed_seq = storage.committed_seq(thread_id).await?;
        let hot = match self.buffer_for(thread_id) {
            Some(buffer) => Some(buffer.lock().await.snapshot()),
            None => None,
        };
        let approvals = storage.list_pending_approvals(thread_id).await?;
        let replay = storage
            .events_after(&thread_stream_id(thread_id), last_seq, committed_seq)
            .await?;
        Ok(Subscription {
            rx,
            committed_seq,
            hot,
            approvals,
            replay,
        })
    }

    fn committed(&self) -> MutexGuard<'_, HashMap<String, i64>> {
        lock(&self.committed)
    }

    fn buffers(&self) -> MutexGuard<'_, HashMap<String, BufferHandle>> {
        lock(&self.buffers)
    }
}

/// Everything a freshly opened subscription needs to catch a client up.
pub struct Subscription {
    /// Live frames published after this subscription attached.
    pub rx: broadcast::Receiver<EventEnvelope>,
    /// Highest committed sequence captured when the subscription opened.
    pub committed_seq: i64,
    /// Hot state of the thread's active turn, when one is running.
    pub hot: Option<TurnHotSnapshot>,
    /// Approvals still awaiting a decision.
    pub approvals: Vec<Approval>,
    /// Committed events after the client's `last_seq`, up to `committed_seq`.
    pub replay: Vec<EventEnvelope>,
}

impl Subscription {
    /// Whether a live frame still has to be delivered.
    ///
    /// Committed frames at or below the captured watermark are already covered by `replay`, and
    /// turn deltas at or below the snapshot's transient sequence are already reflected in `hot`.
    pub fn should_deliver(&self, envelope: &EventEnvelope) -> bool {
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

/// Free-function form of [`Subscription::should_deliver`] for callers that prefer it.
pub fn should_deliver(subscription: &Subscription, envelope: &EventEnvelope) -> bool {
    subscription.should_deliver(envelope)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}
