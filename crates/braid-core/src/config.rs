//! Optional host configuration loaded from `<data dir>/config.toml`.
//!
//! Every key is optional. A missing file or a missing key falls back to the documented default,
//! while a malformed document, a value of the wrong type or an interval/timeout of zero fails
//! closed: a zero interval would make the corresponding background loop spin, so startup must
//! refuse it rather than run it. Unknown keys are ignored so a newer config file stays readable.

use std::path::{Path, PathBuf};

use toml::Table;

use crate::error::CoreError;

/// File name of the host configuration inside the data directory.
const CONFIG_FILE: &str = "config.toml";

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
            let origins = value
                .as_array()
                .ok_or_else(|| invalid(path, "key `allowed_origins` must be an array of strings"))?;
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

        Ok(config)
    }
}

/// Read an optional interval key, rejecting a non-integer, a negative value and zero.
fn positive_integer(
    path: &Path,
    table: &Table,
    key: &str,
    default: u64,
) -> Result<u64, CoreError> {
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
