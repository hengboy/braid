//! Optional host configuration loaded from `<data dir>/config.toml`.
//!
//! Every key is optional. A missing file or a missing key falls back to the documented default,
//! while a malformed document, a value of the wrong type, an interval/timeout of zero or an
//! unsafe worktree root fails closed: a zero quota would disarm a bound and a relative or
//! filesystem-root worktree directory would place managed checkouts outside the host's own
//! state, so startup must refuse either rather than run it. Unknown keys are ignored so a newer
//! config file stays readable.

use std::path::{Path, PathBuf};

use toml::Table;

use crate::error::CoreError;

/// File name of the host configuration inside the data directory.
const CONFIG_FILE: &str = "config.toml";

/// Subdirectory of the host data directory that holds isolated worktrees.
const WORKTREES_DIR: &str = "worktrees";

/// Tunables an operator may override for one host.
///
/// The interval and timeout fields are all strictly positive; [`HostConfig::load_from`] rejects a
/// zero value instead of letting the runtime build a zero-duration timer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostConfig {
    /// Name reported in the host descriptor; the platform host name when unset.
    pub display_name: Option<String>,
    /// Extra origins allowed to open a cross-origin browser session.
    pub allowed_origins: Vec<String>,
    /// Spacing between outbox worker polls in milliseconds.
    pub outbox_poll_interval_ms: u64,
    /// Spacing between background maintenance passes in seconds.
    pub maintenance_interval_secs: u64,
    /// Silence tolerated while a turn streams text, in seconds.
    pub watchdog_streaming_timeout_secs: u64,
    /// Silence tolerated while a turn only produces reasoning, in seconds.
    pub watchdog_reasoning_timeout_secs: u64,
    /// Runtime allowed for a single tool call, in seconds.
    pub watchdog_tool_timeout_secs: u64,
    /// Age at which a completed idle subprocess is reaped, in seconds.
    pub idle_process_reap_secs: u64,
    /// Directory that holds every isolated worktree this host creates.
    pub worktrees_directory: PathBuf,
    /// Directories that held worktrees before a move and still count as managed roots.
    pub previous_worktrees_directories: Vec<PathBuf>,
    /// Largest single file a checkpoint snapshot may include.
    pub checkpoint_max_file_bytes: u64,
    /// Largest number of untracked files a checkpoint snapshot may include.
    pub checkpoint_max_untracked: u64,
    /// Number of turn checkpoints a thread keeps before age-based pruning applies.
    pub checkpoint_max_count: u64,
    /// Age in days after which a checkpoint beyond `checkpoint_max_count` is collectable.
    pub checkpoint_max_age_days: u64,
    /// Upper bound on concurrent workspace file watchers.
    pub max_watchers: u64,
    /// Upper bound on concurrently running terminal sessions.
    pub max_pty_sessions: u64,
    /// Largest attachment this host accepts and forwards to a provider.
    pub max_attachment_bytes: u64,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            display_name: None,
            allowed_origins: Vec::new(),
            outbox_poll_interval_ms: 1_000,
            maintenance_interval_secs: 300,
            watchdog_streaming_timeout_secs: 120,
            watchdog_reasoning_timeout_secs: 300,
            watchdog_tool_timeout_secs: 600,
            idle_process_reap_secs: 300,
            worktrees_directory: crate::storage::default_data_dir().join(WORKTREES_DIR),
            previous_worktrees_directories: Vec::new(),
            checkpoint_max_file_bytes: 10 * 1024 * 1024,
            checkpoint_max_untracked: 5_000,
            checkpoint_max_count: 50,
            checkpoint_max_age_days: 7,
            max_watchers: 16,
            max_pty_sessions: 16,
            max_attachment_bytes: 10 * 1024 * 1024,
        }
    }
}

impl HostConfig {
    /// Built-in defaults, read without touching the filesystem.
    pub fn load_default() -> HostConfig {
        HostConfig::default()
    }

    /// Path of the configuration file inside a data directory.
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(CONFIG_FILE)
    }

    /// Load the configuration at `path`.
    ///
    /// An absent file yields the defaults; any other read, parse, type or range failure is
    /// returned so the caller can refuse to start.
    pub fn load_from(path: &Path) -> Result<HostConfig, CoreError> {
        let contents = match std::fs::read_to_string(path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(HostConfig::default());
            }
            Err(error) => return Err(error.into()),
        };

        let table: Table = toml::from_str(&contents)
            .map_err(|error| invalid(path, &format!("malformed TOML: {error}")))?;
        HostConfig::from_table(path, &table)
    }

    fn from_table(path: &Path, table: &Table) -> Result<HostConfig, CoreError> {
        let defaults = HostConfig::default();
        let mut config = defaults.clone();

        if let Some(value) = table.get("display_name") {
            config.display_name = Some(
                value
                    .as_str()
                    .ok_or_else(|| invalid(path, "key `display_name` must be a string"))?
                    .to_string(),
            );
        }

        if let Some(value) = table.get("allowed_origins") {
            let origins = value.as_array().ok_or_else(|| {
                invalid(path, "key `allowed_origins` must be an array of strings")
            })?;
            let mut parsed = Vec::with_capacity(origins.len());
            for origin in origins {
                parsed.push(
                    origin
                        .as_str()
                        .ok_or_else(|| {
                            invalid(path, "key `allowed_origins` must contain only strings")
                        })?
                        .to_string(),
                );
            }
            config.allowed_origins = parsed;
        }

        config.outbox_poll_interval_ms = positive_integer(
            path,
            table,
            "outbox_poll_interval_ms",
            defaults.outbox_poll_interval_ms,
        )?;
        config.maintenance_interval_secs = positive_integer(
            path,
            table,
            "maintenance_interval_secs",
            defaults.maintenance_interval_secs,
        )?;
        config.watchdog_streaming_timeout_secs = positive_integer(
            path,
            table,
            "watchdog_streaming_timeout_secs",
            defaults.watchdog_streaming_timeout_secs,
        )?;
        config.watchdog_reasoning_timeout_secs = positive_integer(
            path,
            table,
            "watchdog_reasoning_timeout_secs",
            defaults.watchdog_reasoning_timeout_secs,
        )?;
        config.watchdog_tool_timeout_secs = positive_integer(
            path,
            table,
            "watchdog_tool_timeout_secs",
            defaults.watchdog_tool_timeout_secs,
        )?;
        config.idle_process_reap_secs = positive_integer(
            path,
            table,
            "idle_process_reap_secs",
            defaults.idle_process_reap_secs,
        )?;

        if let Some(value) = table.get("worktrees_directory") {
            config.worktrees_directory = absolute_directory(path, "worktrees_directory", value)?;
        }
        validate_worktree_root(path, "worktrees_directory", &config.worktrees_directory)?;

        if let Some(value) = table.get("previous_worktrees_directories") {
            let roots = value.as_array().ok_or_else(|| {
                invalid(
                    path,
                    "key `previous_worktrees_directories` must be an array of strings",
                )
            })?;
            let mut parsed = Vec::with_capacity(roots.len());
            for root in roots {
                parsed.push(absolute_directory(
                    path,
                    "previous_worktrees_directories",
                    root,
                )?);
            }
            config.previous_worktrees_directories = parsed;
        }
        for root in &config.previous_worktrees_directories {
            validate_worktree_root(path, "previous_worktrees_directories", root)?;
        }

        config.checkpoint_max_file_bytes = positive_integer(
            path,
            table,
            "checkpoint_max_file_bytes",
            defaults.checkpoint_max_file_bytes,
        )?;
        config.checkpoint_max_untracked = positive_integer(
            path,
            table,
            "checkpoint_max_untracked",
            defaults.checkpoint_max_untracked,
        )?;
        config.checkpoint_max_count = positive_integer(
            path,
            table,
            "checkpoint_max_count",
            defaults.checkpoint_max_count,
        )?;
        config.checkpoint_max_age_days = positive_integer(
            path,
            table,
            "checkpoint_max_age_days",
            defaults.checkpoint_max_age_days,
        )?;
        config.max_watchers = positive_integer(path, table, "max_watchers", defaults.max_watchers)?;
        config.max_pty_sessions =
            positive_integer(path, table, "max_pty_sessions", defaults.max_pty_sessions)?;
        config.max_attachment_bytes = positive_integer(
            path,
            table,
            "max_attachment_bytes",
            defaults.max_attachment_bytes,
        )?;

        Ok(config)
    }
}

/// Read one worktree root, rejecting a non-string and a relative path.
fn absolute_directory(path: &Path, key: &str, value: &toml::Value) -> Result<PathBuf, CoreError> {
    let raw = value
        .as_str()
        .ok_or_else(|| invalid(path, &format!("key `{key}` must be a string")))?;
    let root = PathBuf::from(raw);
    if !root.is_absolute() {
        return Err(invalid(
            path,
            &format!("key `{key}` must be an absolute path"),
        ));
    }
    Ok(root)
}

/// Reject a filesystem root such as `/`, which would make every path a managed worktree.
fn validate_worktree_root(path: &Path, key: &str, root: &Path) -> Result<(), CoreError> {
    if root.parent().is_none() {
        return Err(invalid(
            path,
            &format!("key `{key}` must not be a filesystem root"),
        ));
    }
    Ok(())
}

/// Read an optional interval key, rejecting a non-integer, a negative value and zero.
fn positive_integer(path: &Path, table: &Table, key: &str, default: u64) -> Result<u64, CoreError> {
    let Some(value) = table.get(key) else {
        return Ok(default);
    };
    let Some(value) = value.as_integer() else {
        return Err(invalid(
            path,
            &format!("key `{key}` must be a positive integer"),
        ));
    };
    if value < 1 {
        return Err(invalid(
            path,
            &format!("key `{key}` must be greater than zero"),
        ));
    }
    Ok(value as u64)
}

fn invalid(path: &Path, reason: &str) -> CoreError {
    CoreError::InvalidInput(format!("invalid host config {}: {reason}", path.display()))
}
