//! Braid host core.
//!
//! This crate owns everything a single Braid host persists and schedules locally: the SQLite
//! schema with its split read/write pools, the durable host identity, the content-addressed blob
//! store and, on top of those, the turn runtime. It depends only on the wire schema crate and
//! never on an agent adapter, a desktop shell or a server transport.

use std::time::{SystemTime, UNIX_EPOCH};

pub mod auth;
pub mod blob_store;
pub mod config;
pub mod diagnostics;
pub mod error;
pub mod fs_sandbox;
pub mod host_identity;
pub mod host_registry;
pub mod isolation;
pub mod metrics;
pub mod ports;
pub mod redaction;
pub mod runtime;
pub mod ssh_agent;
pub mod storage;
pub mod subagent_files;
pub mod testing;
pub mod text;
pub mod trust;

pub use config::HostConfig;

/// Current wall-clock time in milliseconds since the Unix epoch.
///
/// Every persisted timestamp in this crate uses this clock so projections, receipts and
/// maintenance cutoffs share one monotonic-in-practice ordering key.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}
