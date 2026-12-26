//! Append-only JSONL plugin audit log with size-based rotation.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use braid_protocol::plugin::{PluginAuditEntry, PluginAuditResponse};

use crate::error::{PluginError, PluginResult};

/// Default rotation threshold for `audit.log` (one megabyte).
pub const DEFAULT_AUDIT_MAX_BYTES: u64 = 1024 * 1024;

/// Current wall-clock time in Unix milliseconds.
pub fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// Create one structured audit entry stamped with the current time.
pub fn make_audit_entry(
    actor: &str,
    plugin_key: &str,
    action: &str,
    outcome: &str,
    detail: impl Into<String>,
) -> PluginAuditEntry {
    PluginAuditEntry {
        ts: now_millis(),
        actor: actor.to_owned(),
        plugin_key: plugin_key.to_owned(),
        action: action.to_owned(),
        outcome: outcome.to_owned(),
        detail: detail.into(),
    }
}

/// Append-only audit log stored under `<data_dir>/plugins-data/audit.log`.
#[derive(Debug, Clone)]
pub struct PluginAuditLog {
    path: PathBuf,
    max_bytes: u64,
}

impl PluginAuditLog {
    /// Create an audit log handle rooted at `<data_dir>/plugins-data/audit.log`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("plugins-data").join("audit.log"),
            max_bytes: DEFAULT_AUDIT_MAX_BYTES,
        }
    }

    /// Override the rotation threshold.
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes.max(1);
        self
    }

    /// Path of the active log file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Path of the single rotated log file.
    pub fn rotated_path(&self) -> PathBuf {
        self.path.with_extension("log.1")
    }

    /// Append one entry as a single JSON line, rotating first when the threshold would be crossed.
    pub fn append(&self, entry: &PluginAuditEntry) -> PluginResult<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut line = serde_json::to_string(entry)?;
        line.push('\n');
        let current_len = fs::metadata(&self.path).map(|meta| meta.len()).unwrap_or(0);
        if current_len > 0 && current_len.saturating_add(line.len() as u64) > self.max_bytes {
            let rotated = self.rotated_path();
            if rotated.exists() {
                let _ = fs::remove_file(&rotated);
            }
            fs::rename(&self.path, &rotated)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.flush()?;
        Ok(())
    }

    /// Read the most recent `limit` entries, preserving chronological order.
    pub fn list_recent(&self, limit: usize) -> PluginResult<PluginAuditResponse> {
        if limit == 0 {
            return Ok(PluginAuditResponse::default());
        }
        let mut entries = Vec::new();
        for path in [self.rotated_path(), self.path.clone()] {
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(entry) = serde_json::from_str::<PluginAuditEntry>(trimmed) {
                    entries.push(entry);
                }
            }
        }
        if entries.len() > limit {
            entries.drain(0..entries.len() - limit);
        }
        Ok(PluginAuditResponse { entries })
    }
}

/// Ensure the log directory exists; returns a storage error when it cannot be created.
pub fn ensure_audit_dir(data_dir: &Path) -> PluginResult<()> {
    fs::create_dir_all(data_dir.join("plugins-data")).map_err(PluginError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_rotate_and_read_recent() {
        let temp = tempfile::tempdir().unwrap();
        let log = PluginAuditLog::new(temp.path()).with_max_bytes(200);
        for index in 0..8 {
            log.append(&make_audit_entry(
                "operator",
                "braid.test",
                "install",
                "ok",
                format!("entry-{index}-padding-padding-padding"),
            ))
            .unwrap();
        }
        assert!(log.rotated_path().exists());
        let recent = log.list_recent(3).unwrap();
        assert!(!recent.entries.is_empty() && recent.entries.len() <= 3);
        assert!(recent.entries.last().unwrap().detail.contains("entry-7"));
        assert!(recent.entries[0].ts <= recent.entries.last().unwrap().ts);
    }
}
