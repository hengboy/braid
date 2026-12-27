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
pub mod host_identity;
pub mod host_registry;
mod json_fields;
pub mod metrics;
pub mod ports;
pub mod proxy;
pub mod redaction;
pub mod runtime;
pub mod storage;
pub mod subagent_files;
pub mod sync;
pub mod testing;
pub mod text;
pub mod trust;
pub mod worktree_naming;

pub use config::HostConfig;
pub use ports::{AGENT_TEAM_PLUGIN_KEY, AllowAllPluginsGate, PluginRuntimeGate};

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

/// Days since 1970-01-01 of a proleptic Gregorian civil date.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = i64::from(month);
    let day = i64::from(day);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
