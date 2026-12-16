//! Redacted, bounded diagnostics exported for support.
//!
//! A diagnostics bundle is meant to leave the machine: it is pasted into an issue or attached to a
//! support request, so it carries only the redacted host configuration and a bounded tail of the
//! newest log output, plus counters that describe the running host without exposing row content.
//! The tail is trimmed from the front on a UTF-8 boundary so the most recent — and therefore most
//! useful — lines always survive the size cap.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use braid_protocol::host::HostDescriptor;
use braid_protocol::http::{DiagnosticsBundle, DiagnosticsRuntimeSummary};

use crate::error::CoreError;
use crate::redaction::redact;
use crate::storage::Storage;

/// Directory holding the rotated log files beside the host database.
const LOG_DIR_NAME: &str = "logs";

/// Prefix of the rotated log file names.
const LOG_FILE_PREFIX: &str = "braid.log";

/// Maximum number of log bytes carried by one bundle.
const LOG_TAIL_LIMIT: usize = 256 * 1024;

/// Host configuration file read for the bundle.
const CONFIG_FILE_NAME: &str = "config.toml";

/// Collect a redacted diagnostics bundle for `data_dir`.
///
/// The configuration text and the log tail pass through the shared redaction policy before they
/// are returned. A missing configuration file or log directory yields empty text, an unreadable
/// configuration file surfaces as [`CoreError::Io`], and unreadable individual log files are
/// skipped. The runtime counters are read from the SQLite read pool and `uptime_ms` is measured
/// from `started_at_ms` against the current clock.
pub async fn collect(
    data_dir: &Path,
    host: HostDescriptor,
    storage: &Storage,
    started_at_ms: i64,
) -> Result<DiagnosticsBundle, CoreError> {
    let generated_at = crate::now_ms();
    let uptime_ms =
        u64::try_from(generated_at.saturating_sub(started_at_ms).max(0)).unwrap_or_default();
    let metrics = crate::metrics::global().snapshot();
    let runtime = DiagnosticsRuntimeSummary {
        uptime_ms,
        thread_count: count(storage, "SELECT COUNT(*) FROM proj_threads").await?,
        turn_count: count(storage, "SELECT COUNT(*) FROM proj_turns").await?,
        pending_approval_count: count(
            storage,
            "SELECT COUNT(*) FROM proj_approvals WHERE status = 'pending'",
        )
        .await?,
        device_token_count: count(
            storage,
            "SELECT COUNT(*) FROM auth_tokens WHERE revoked_at IS NULL",
        )
        .await?,
        actor_command_wait_p50_ms: metrics.actor_command_wait_ms.p50_ms,
        actor_command_wait_p95_ms: metrics.actor_command_wait_ms.p95_ms,
        actor_command_wait_p99_ms: metrics.actor_command_wait_ms.p99_ms,
        actor_queue_depth: metrics.actor_queue_depth,
        delta_sql_queries: metrics.delta_sql_queries,
        persist_tx_count: metrics.persist_tx_count,
        blob_bytes_written: metrics.blob_bytes_written,
        blob_write_amplification: metrics.blob_write_amplification,
        provider_processes: metrics.provider_processes,
        subscribe_p50_ms: metrics.subscribe_ms.p50_ms,
        subscribe_p95_ms: metrics.subscribe_ms.p95_ms,
        subscribe_p99_ms: metrics.subscribe_ms.p99_ms,
        ws_frames_out: metrics.ws_frames_out,
        delta_frames_merged: metrics.delta_frames_merged,
    };
    Ok(DiagnosticsBundle {
        generated_at,
        host,
        config_toml: read_config(data_dir)?,
        runtime,
        log_tail: read_log_tail(data_dir)?,
    })
}

/// Run one `COUNT(*)` query on the read pool and return it as an unsigned counter.
async fn count(storage: &Storage, sql: &'static str) -> Result<u64, CoreError> {
    let counts: i64 = sqlx::query_scalar(sql)
        .fetch_one(storage.read_pool())
        .await?;
    Ok(u64::try_from(counts).unwrap_or_default())
}

/// Read the host configuration and redact it, treating a missing file as empty text.
fn read_config(data_dir: &Path) -> Result<String, CoreError> {
    match fs::read_to_string(data_dir.join(CONFIG_FILE_NAME)) {
        Ok(text) => Ok(redact(&text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(CoreError::Io(error)),
    }
}

/// Collect, redact and bound the newest log output.
///
/// Files directly under the log directory whose names start with `braid.log` are read newest
/// first, each contributing only the bytes still missing from the size budget, and a missing log
/// directory yields empty text. The retained tail of each file is then joined oldest first, so the
/// bundle reads chronologically while the newest bytes always survive the cap.
fn read_log_tail(data_dir: &Path) -> Result<String, CoreError> {
    let logs_dir = data_dir.join(LOG_DIR_NAME);
    let entries = match fs::read_dir(&logs_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(CoreError::Io(error)),
    };

    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(LOG_FILE_PREFIX) {
            continue;
        }
        if !entry.file_type().is_ok_and(|file_type| file_type.is_file()) {
            continue;
        }
        paths.push(entry.path());
    }
    // Rotated names carry a date suffix, so the file name orders them oldest first.
    paths.sort();

    // Spend the budget from the newest file backwards, recording how much of each file it keeps.
    let mut retained: Vec<(PathBuf, usize)> = Vec::with_capacity(paths.len());
    let mut remaining = LOG_TAIL_LIMIT;
    for path in paths.iter().rev() {
        if remaining == 0 {
            break;
        }
        let Ok(metadata) = fs::metadata(path) else {
            continue;
        };
        let len = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
        if len == 0 {
            continue;
        }
        let take = len.min(remaining);
        remaining -= take;
        retained.push((path.clone(), take));
    }

    let mut raw = Vec::new();
    for (path, take) in retained.into_iter().rev() {
        let Ok(bytes) = read_file_end(&path, take) else {
            continue;
        };
        raw.extend_from_slice(&bytes);
    }
    let text = String::from_utf8_lossy(&raw);
    Ok(bounded_tail(&redact(&text)))
}

/// Read at most `limit` bytes from the end of `path`.
fn read_file_end(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let take = len.min(u64::try_from(limit).unwrap_or(u64::MAX));
    file.seek(SeekFrom::Start(len - take))?;
    let mut buffer = Vec::new();
    file.take(take).read_to_end(&mut buffer)?;
    Ok(buffer)
}

/// Keep the last [`LOG_TAIL_LIMIT`] bytes of `text` on a UTF-8 boundary.
///
/// The cut prefers the first newline after the byte offset so the returned text starts at a whole
/// line whenever one is available inside the window; the tail end is never dropped.
fn bounded_tail(text: &str) -> String {
    if text.len() <= LOG_TAIL_LIMIT {
        return text.to_owned();
    }
    let mut start = text.len() - LOG_TAIL_LIMIT;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    if let Some(offset) = text.as_bytes()[start..]
        .iter()
        .position(|byte| *byte == b'\n')
    {
        start += offset + 1;
    }
    text[start..].to_owned()
}
