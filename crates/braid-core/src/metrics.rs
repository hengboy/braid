//! Zero-dependency runtime metrics for baseline measurement and regression tracking.
//!
//! Every counter is an atomic add and every latency is recorded in a fixed-bucket histogram, so
//! recording a metric never allocates, blocks or touches the database. The process-wide
//! [`global`] instance is what the runtime, blob store, adapters and server report into; a local
//! [`RuntimeMetrics`] can be built for isolated tests and benchmarks.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Inclusive upper bounds, in milliseconds, of the fixed histogram buckets.
const BUCKET_BOUNDS_MS: [u64; 16] = [
    1, 2, 5, 10, 20, 35, 50, 75, 100, 250, 500, 1_000, 2_500, 5_000, 15_000, 60_000,
];

/// A snapshot of one fixed-bucket latency histogram.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistogramSnapshot {
    /// Number of recorded samples.
    pub count: u64,
    /// 50th percentile estimate in milliseconds.
    pub p50_ms: u64,
    /// 95th percentile estimate in milliseconds.
    pub p95_ms: u64,
    /// 99th percentile estimate in milliseconds.
    pub p99_ms: u64,
    /// Largest recorded sample in milliseconds.
    pub max_ms: u64,
}

/// A fixed-bucket latency histogram backed by atomics.
pub struct Histogram {
    buckets: [AtomicU64; BUCKET_BOUNDS_MS.len()],
    overflow: AtomicU64,
    count: AtomicU64,
    sum_ms: AtomicU64,
    max_ms: AtomicU64,
}

impl Histogram {
    /// Create an empty histogram.
    pub const fn new() -> Self {
        Self {
            buckets: [const { AtomicU64::new(0) }; BUCKET_BOUNDS_MS.len()],
            overflow: AtomicU64::new(0),
            count: AtomicU64::new(0),
            sum_ms: AtomicU64::new(0),
            max_ms: AtomicU64::new(0),
        }
    }

    /// Record one latency sample in milliseconds.
    pub fn observe_ms(&self, ms: u64) {
        let index = BUCKET_BOUNDS_MS
            .iter()
            .position(|bound| ms <= *bound)
            .unwrap_or(BUCKET_BOUNDS_MS.len());
        if index < BUCKET_BOUNDS_MS.len() {
            self.buckets[index].fetch_add(1, Ordering::Relaxed);
        } else {
            self.overflow.fetch_add(1, Ordering::Relaxed);
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        self.sum_ms.fetch_add(ms, Ordering::Relaxed);
        self.max_ms.fetch_max(ms, Ordering::Relaxed);
    }

    /// Take a consistent-enough read-only snapshot of the histogram.
    pub fn snapshot(&self) -> HistogramSnapshot {
        let count = self.count.load(Ordering::Relaxed);
        let max_ms = self.max_ms.load(Ordering::Relaxed);
        HistogramSnapshot {
            count,
            p50_ms: self.percentile(count, 50, max_ms),
            p95_ms: self.percentile(count, 95, max_ms),
            p99_ms: self.percentile(count, 99, max_ms),
            max_ms,
        }
    }

    fn percentile(&self, count: u64, percentile: u64, max_ms: u64) -> u64 {
        if count == 0 {
            return 0;
        }
        let rank = (count.saturating_mul(percentile).div_ceil(100)).max(1);
        let mut cumulative = 0;
        for (index, bound) in BUCKET_BOUNDS_MS.iter().enumerate() {
            cumulative += self.buckets[index].load(Ordering::Relaxed);
            if cumulative >= rank {
                return *bound;
            }
        }
        cumulative += self.overflow.load(Ordering::Relaxed);
        if cumulative >= rank { max_ms } else { 0 }
    }
}

impl Default for Histogram {
    fn default() -> Self {
        Self::new()
    }
}

/// A read-only snapshot of every runtime metric.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RuntimeMetricsSnapshot {
    /// Time a submitted command waited in the actor channel before its handler started.
    pub actor_command_wait_ms: HistogramSnapshot,
    /// Commands currently queued for the serial actor.
    pub actor_queue_depth: u64,
    /// SQLite turn reads performed on the high-frequency streaming delta path.
    pub delta_sql_queries: u64,
    /// Persisted write transactions opened by the host core.
    pub persist_tx_count: u64,
    /// Bytes actually written to the content-addressed blob store.
    pub blob_bytes_written: u64,
    /// Logical payload bytes that produced those blob writes.
    pub blob_bytes_logical: u64,
    /// Ratio of [`Self::blob_bytes_written`] to [`Self::blob_bytes_logical`].
    pub blob_write_amplification: f64,
    /// Provider subprocesses currently alive.
    pub provider_processes: u64,
    /// Time spent building one thread subscription snapshot.
    pub subscribe_ms: HistogramSnapshot,
    /// WebSocket frames written to clients.
    pub ws_frames_out: u64,
    /// Delta frames collapsed into fewer outbound frames by server-side merging.
    pub delta_frames_merged: u64,
}

/// Process-wide additive metrics recorded by the running host.
pub struct RuntimeMetrics {
    actor_command_wait_ms: Histogram,
    actor_queue_depth: AtomicU64,
    delta_sql_queries: AtomicU64,
    persist_tx_count: AtomicU64,
    blob_bytes_written: AtomicU64,
    blob_bytes_logical: AtomicU64,
    provider_processes: AtomicU64,
    subscribe_ms: Histogram,
    ws_frames_out: AtomicU64,
    delta_frames_merged: AtomicU64,
}

impl RuntimeMetrics {
    /// Create an empty metric set.
    pub fn new() -> Self {
        Self {
            actor_command_wait_ms: Histogram::new(),
            actor_queue_depth: AtomicU64::new(0),
            delta_sql_queries: AtomicU64::new(0),
            persist_tx_count: AtomicU64::new(0),
            blob_bytes_written: AtomicU64::new(0),
            blob_bytes_logical: AtomicU64::new(0),
            provider_processes: AtomicU64::new(0),
            subscribe_ms: Histogram::new(),
            ws_frames_out: AtomicU64::new(0),
            delta_frames_merged: AtomicU64::new(0),
        }
    }

    /// Record that a command entered the actor queue.
    pub fn record_actor_command_enqueued(&self) {
        self.actor_queue_depth.fetch_add(1, Ordering::Relaxed);
    }

    /// Record that the actor took one command off its queue.
    pub fn record_actor_command_dequeued(&self) {
        let _ =
            self.actor_queue_depth
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |depth| {
                    Some(depth.saturating_sub(1))
                });
    }

    /// Record how long a command waited in the actor queue.
    pub fn record_actor_command_wait_ms(&self, ms: u64) {
        self.actor_command_wait_ms.observe_ms(ms);
    }

    /// Record one SQLite turn read on the streaming delta path.
    pub fn record_delta_sql_query(&self) {
        self.delta_sql_queries.fetch_add(1, Ordering::Relaxed);
    }

    /// Record one persisted write transaction.
    pub fn record_persist_tx(&self) {
        self.persist_tx_count.fetch_add(1, Ordering::Relaxed);
    }

    /// Record one blob write with its total written bytes and the logical payload bytes behind it.
    pub fn record_blob_write(&self, written_bytes: u64, logical_bytes: u64) {
        self.blob_bytes_written
            .fetch_add(written_bytes, Ordering::Relaxed);
        self.blob_bytes_logical
            .fetch_add(logical_bytes, Ordering::Relaxed);
    }

    /// Record that one provider subprocess was spawned.
    pub fn record_provider_process_spawned(&self) {
        self.provider_processes.fetch_add(1, Ordering::Relaxed);
    }

    /// Record that one provider subprocess exited or was reaped.
    pub fn record_provider_process_exited(&self) {
        let _ =
            self.provider_processes
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                    Some(count.saturating_sub(1))
                });
    }

    /// Record one completed thread subscription snapshot read.
    pub fn record_subscribe_ms(&self, ms: u64) {
        self.subscribe_ms.observe_ms(ms);
    }

    /// Start a guard that records the subscription duration when dropped.
    pub fn time_subscribe(&self) -> Timer<'_> {
        Timer::new(self, TimerKind::Subscribe)
    }

    /// Record one WebSocket frame written to a client.
    pub fn record_ws_frame_out(&self) {
        self.ws_frames_out.fetch_add(1, Ordering::Relaxed);
    }

    /// Record delta frames removed by server-side coalescing.
    pub fn record_delta_frame_merged(&self) {
        self.delta_frames_merged.fetch_add(1, Ordering::Relaxed);
    }

    /// Snapshot every metric.
    pub fn snapshot(&self) -> RuntimeMetricsSnapshot {
        let written = self.blob_bytes_written.load(Ordering::Relaxed);
        let logical = self.blob_bytes_logical.load(Ordering::Relaxed);
        let blob_write_amplification = if logical == 0 {
            if written == 0 { 0.0 } else { written as f64 }
        } else {
            written as f64 / logical as f64
        };
        RuntimeMetricsSnapshot {
            actor_command_wait_ms: self.actor_command_wait_ms.snapshot(),
            actor_queue_depth: self.actor_queue_depth.load(Ordering::Relaxed),
            delta_sql_queries: self.delta_sql_queries.load(Ordering::Relaxed),
            persist_tx_count: self.persist_tx_count.load(Ordering::Relaxed),
            blob_bytes_written: written,
            blob_bytes_logical: logical,
            blob_write_amplification,
            provider_processes: self.provider_processes.load(Ordering::Relaxed),
            subscribe_ms: self.subscribe_ms.snapshot(),
            ws_frames_out: self.ws_frames_out.load(Ordering::Relaxed),
            delta_frames_merged: self.delta_frames_merged.load(Ordering::Relaxed),
        }
    }
}

impl Default for RuntimeMetrics {
    fn default() -> Self {
        Self::new()
    }
}

/// Process-wide metric set shared by every host component.
pub fn global() -> &'static RuntimeMetrics {
    static GLOBAL: OnceLock<RuntimeMetrics> = OnceLock::new();
    GLOBAL.get_or_init(RuntimeMetrics::new)
}

/// Which histogram a [`Timer`] records into when dropped.
#[derive(Clone, Copy)]
enum TimerKind {
    Subscribe,
}

/// Records elapsed milliseconds into one histogram when dropped.
pub struct Timer<'a> {
    metrics: &'a RuntimeMetrics,
    kind: TimerKind,
    started: Instant,
}

impl<'a> Timer<'a> {
    fn new(metrics: &'a RuntimeMetrics, kind: TimerKind) -> Self {
        Self {
            metrics,
            kind,
            started: Instant::now(),
        }
    }
}

impl Drop for Timer<'_> {
    fn drop(&mut self) {
        let elapsed = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match self.kind {
            TimerKind::Subscribe => self.metrics.record_subscribe_ms(elapsed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_snapshots_fixed_bucket_percentiles() {
        let metrics = RuntimeMetrics::new();
        for value in 1..=100u64 {
            metrics.record_actor_command_wait_ms(value);
        }
        let snapshot = metrics.snapshot().actor_command_wait_ms;
        assert_eq!(snapshot.count, 100);
        assert_eq!(snapshot.p50_ms, 50);
        assert_eq!(snapshot.p95_ms, 100);
        assert_eq!(snapshot.p99_ms, 100);
        assert_eq!(snapshot.max_ms, 100);
    }

    #[test]
    fn histogram_reports_overflow_with_largest_sample() {
        let histogram = Histogram::new();
        histogram.observe_ms(70_000);
        let snapshot = histogram.snapshot();
        assert_eq!(snapshot.count, 1);
        assert_eq!(snapshot.p50_ms, 70_000);
        assert_eq!(snapshot.p95_ms, 70_000);
        assert_eq!(snapshot.p99_ms, 70_000);
        assert_eq!(snapshot.max_ms, 70_000);
    }

    #[test]
    fn empty_histogram_reports_zeroes() {
        assert_eq!(Histogram::new().snapshot(), HistogramSnapshot::default());
    }

    #[test]
    fn counters_gauge_and_amplification_accumulate() {
        let metrics = RuntimeMetrics::new();
        metrics.record_actor_command_enqueued();
        metrics.record_actor_command_enqueued();
        metrics.record_actor_command_dequeued();
        metrics.record_delta_sql_query();
        metrics.record_persist_tx();
        metrics.record_blob_write(300, 100);
        metrics.record_provider_process_spawned();
        metrics.record_provider_process_spawned();
        metrics.record_provider_process_exited();
        metrics.record_ws_frame_out();
        metrics.record_delta_frame_merged();

        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.actor_queue_depth, 1);
        assert_eq!(snapshot.delta_sql_queries, 1);
        assert_eq!(snapshot.persist_tx_count, 1);
        assert_eq!(snapshot.blob_bytes_written, 300);
        assert_eq!(snapshot.blob_bytes_logical, 100);
        assert!((snapshot.blob_write_amplification - 3.0).abs() < f64::EPSILON);
        assert_eq!(snapshot.provider_processes, 1);
        assert_eq!(snapshot.ws_frames_out, 1);
        assert_eq!(snapshot.delta_frames_merged, 1);
    }

    #[test]
    fn gauges_saturate_at_zero() {
        let metrics = RuntimeMetrics::new();
        metrics.record_actor_command_dequeued();
        metrics.record_provider_process_exited();
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.actor_queue_depth, 0);
        assert_eq!(snapshot.provider_processes, 0);
    }

    #[test]
    fn subscribe_timer_records_on_drop() {
        let metrics = RuntimeMetrics::new();
        {
            let _timer = metrics.time_subscribe();
        }
        assert_eq!(metrics.snapshot().subscribe_ms.count, 1);
    }
}
