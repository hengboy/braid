//! Frame coalescing and bounded replay retention for one terminal session.
//!
//! A session reader hands raw output to a coalescer that publishes frames of at most 64 KiB no
//! later than one flush interval. Publication never blocks: a subscriber that stops draining only
//! loses live frames, while the replay ring keeps the trailing 64 KiB for a later attach. The
//! reader therefore keeps pacing the child no matter how slow its consumer is.

use braid_core::sync::MutexRecovery;
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

/// Largest frame a subscriber receives.
pub(crate) const MAX_FRAME_BYTES: usize = 64 * 1024;
/// Longest a byte waits before it is published.
pub(crate) const FLUSH_INTERVAL: Duration = Duration::from_millis(16);
/// Trailing output retained for a pre-attach or post-exit replay.
pub(crate) const REPLAY_CAPACITY: usize = 64 * 1024;
/// Raw chunks the reader may queue before it has to wait for the coalescer.
const RAW_CHANNEL_CAPACITY: usize = 32;
/// Published frames a subscriber may fall behind before live frames are dropped.
const SUBSCRIBER_CAPACITY: usize = 256;

/// Lock a mutex while treating a poisoned lock as still usable.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock_or_recover()
}

/// Bounded replay buffer plus the single live subscriber of a session.
pub(crate) struct OutputSink {
    replay: Mutex<VecDeque<u8>>,
    subscriber: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
}

impl OutputSink {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            replay: Mutex::new(VecDeque::with_capacity(REPLAY_CAPACITY)),
            subscriber: Mutex::new(None),
        })
    }

    /// Register the newest subscriber and return its frame receiver.
    ///
    /// Replacing an earlier subscriber drops its sender, so a superseded attachment ends instead of
    /// competing for frames.
    pub(crate) fn subscribe(&self) -> mpsc::Receiver<Vec<u8>> {
        let (sender, receiver) = mpsc::channel(SUBSCRIBER_CAPACITY);
        *lock(&self.subscriber) = Some(sender);
        receiver
    }

    /// End the current attachment, letting its receiver drain and then close.
    pub(crate) fn unsubscribe(&self) {
        lock(&self.subscriber).take();
    }

    /// Append output to the replay ring and offer it to the live subscriber without blocking.
    fn publish(&self, frame: &[u8]) {
        if frame.is_empty() {
            return;
        }
        {
            let mut replay = lock(&self.replay);
            replay.extend(frame);
            let overflow = replay.len().saturating_sub(REPLAY_CAPACITY);
            if overflow > 0 {
                replay.drain(..overflow);
            }
        }
        if let Some(subscriber) = lock(&self.subscriber).as_ref() {
            let _ = subscriber.try_send(frame.to_vec());
        }
    }

    /// The output retained for a pre-attach or post-exit replay.
    pub(crate) fn backlog(&self) -> Vec<u8> {
        lock(&self.replay).iter().copied().collect()
    }
}

/// Create the raw channel between a blocking reader thread and the coalescer.
pub(crate) fn raw_channel() -> (SyncSender<Vec<u8>>, Receiver<Vec<u8>>) {
    sync_channel(RAW_CHANNEL_CAPACITY)
}

/// Merge raw reader chunks into bounded frames and publish them until the reader disconnects.
pub(crate) async fn coalesce(raw: Receiver<Vec<u8>>, sink: Arc<OutputSink>) {
    let mut pending = Vec::with_capacity(MAX_FRAME_BYTES);
    let mut ticker = tokio::time::interval(FLUSH_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ticker.tick().await;
    loop {
        ticker.tick().await;
        let mut disconnected = false;
        loop {
            match raw.try_recv() {
                Ok(chunk) => append(&mut pending, &chunk, &sink),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        flush(&mut pending, &sink);
        if disconnected {
            return;
        }
    }
}

/// Append a raw chunk, publishing a full frame as soon as it reaches the size bound.
fn append(pending: &mut Vec<u8>, chunk: &[u8], sink: &OutputSink) {
    let mut rest = chunk;
    while !rest.is_empty() {
        let space = MAX_FRAME_BYTES - pending.len();
        let take = space.min(rest.len());
        pending.extend_from_slice(&rest[..take]);
        rest = &rest[take..];
        if pending.len() == MAX_FRAME_BYTES {
            flush(pending, sink);
        }
    }
}

/// Publish and clear whatever output is pending.
fn flush(pending: &mut Vec<u8>, sink: &OutputSink) {
    if !pending.is_empty() {
        sink.publish(pending);
        pending.clear();
    }
}
