//! Optional host configuration loaded from `<data dir>/config.toml`.
//!
//! Every key is optional. A missing file or a missing key falls back to the documented default,
//! while a malformed document, a value of the wrong type, an interval/timeout of zero or an
//! unsafe worktree root fails closed: a zero quota would disarm a bound and a relative or
//! filesystem-root worktree directory would place managed checkouts outside the host's own
//! state, so startup must refuse either rather than run it. Unknown keys are ignored so a newer
//! config file stays readable.

use std::path::{Path, PathBuf};

use braid_protocol::domain::BackgroundTaskWakePolicy;
use toml::Table;

use crate::error::CoreError;

/// File name of the host configuration inside the data directory.
const CONFIG_FILE: &str = "config.toml";

/// Subdirectory of the host data directory that holds isolated worktrees.
const WORKTREES_DIR: &str = "worktrees";

/// What the managed OpenCode server may do with the user's configured MCP servers.
///
/// Every local command server is a separate `npx` process that the server starts once per
/// directory, so the default keeps the remote servers a user configured while dropping the local
/// fan-out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenCodeMcpPolicy {
    /// Disable every local command server and keep every remote server.
    #[default]
    RemoteOnly,
    /// Start the managed server with the user's own MCP configuration untouched.
    Inherit,
    /// Disable every configured MCP server.
    Off,
}

/// One ACP agent the host may launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpAgentConfig {
    /// Identifier the agent registers under.
    pub agent_id: String,
    /// Executable that speaks the agent protocol.
    pub command: String,
    /// Arguments passed to `command`.
    pub args: Vec<String>,
}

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
    /// Peer host names or IP literals exempt from pairing redemption SSRF blocking.
    pub pairing_allowed_hosts: Vec<String>,
    /// Spacing between outbox worker polls in milliseconds.
    pub outbox_poll_interval_ms: u64,
    /// Spacing between background maintenance passes in seconds.
    pub maintenance_interval_secs: u64,
    /// Age in days after which non-activity, non-streaming events are pruned; `0` disables.
    pub events_retention_days: u64,
    /// Silence tolerated while a turn streams text, in seconds.
    pub watchdog_streaming_timeout_secs: u64,
    /// Silence tolerated while a turn only produces reasoning, in seconds.
    pub watchdog_reasoning_timeout_secs: u64,
    /// Runtime allowed for a single tool call, in seconds.
    pub watchdog_tool_timeout_secs: u64,
    /// Absolute deadline allowed for one provider-managed background wait, in seconds.
    pub background_wait_timeout_secs: u64,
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
    /// Upper bound on exclusive provider subprocesses; `0` means unlimited.
    pub max_provider_processes: u64,
    /// Largest attachment this host accepts and forwards to a provider.
    pub max_attachment_bytes: u64,
    /// Directory that holds newly initialized local projects, when one can be resolved.
    pub projects_directory: Option<PathBuf>,
    /// ACP registry the host may resolve agents from.
    pub acp_registry_url: Option<String>,
    /// OpenCode server the host may talk to instead of spawning the CLI.
    pub opencode_server_url: Option<String>,
    /// MCP fan-out policy of a managed OpenCode server.
    pub opencode_mcp: OpenCodeMcpPolicy,
    /// ACP agents configured for this host.
    pub acp_agents: Vec<AcpAgentConfig>,
    /// Whether the Claude SDK bridge integration is enabled.
    pub sdk_bridge_enabled: bool,
    /// Override for the Claude SDK bridge executable.
    pub sdk_bridge_path: Option<PathBuf>,
    /// Whether the bridge should use the CLI bundled with the host.
    pub sdk_bridge_use_bundled_cli: bool,
    /// Timeout for a lightweight generation request, in seconds.
    pub lightweight_generation_timeout_secs: u64,
    /// Whether a failed background service task wakes a new host-directed turn.
    pub background_service_failure_wake: BackgroundTaskWakePolicy,
}

impl Default for HostConfig {
    fn default() -> Self {
        let projects_directory =
            derived_projects_directory(&canonicalize_lenient(&crate::storage::default_data_dir()));
        Self {
            display_name: None,
            allowed_origins: Vec::new(),
            pairing_allowed_hosts: Vec::new(),
            outbox_poll_interval_ms: 1_000,
            maintenance_interval_secs: 300,
            events_retention_days: 30,
            watchdog_streaming_timeout_secs: 120,
            watchdog_reasoning_timeout_secs: 300,
            watchdog_tool_timeout_secs: 600,
            background_wait_timeout_secs: 3600,
            idle_process_reap_secs: 60,
            worktrees_directory: crate::storage::default_data_dir().join(WORKTREES_DIR),
            previous_worktrees_directories: Vec::new(),
            checkpoint_max_file_bytes: 10 * 1024 * 1024,
            checkpoint_max_untracked: 5_000,
            checkpoint_max_count: 50,
            checkpoint_max_age_days: 7,
            max_watchers: 16,
            max_pty_sessions: 16,
            max_provider_processes: 0,
            max_attachment_bytes: 10 * 1024 * 1024,
            projects_directory,
            acp_registry_url: None,
            opencode_server_url: None,
            opencode_mcp: OpenCodeMcpPolicy::default(),
            acp_agents: Vec::new(),
            sdk_bridge_enabled: false,
            sdk_bridge_path: None,
            sdk_bridge_use_bundled_cli: false,
            lightweight_generation_timeout_secs: 15,
            background_service_failure_wake: BackgroundTaskWakePolicy::NotifyOnly,
        }
    }
}

impl HostConfig {
    /// Built-in defaults.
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
                let config = HostConfig {
                    projects_directory: resolve_projects_directory(path, None)?,
                    ..HostConfig::default()
                };
                return Ok(config);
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
        config.pairing_allowed_hosts = parse_pairing_allowed_hosts(path, table)?;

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
        config.events_retention_days = non_negative_integer(
            path,
            table,
            "events_retention_days",
            defaults.events_retention_days,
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
        config.background_wait_timeout_secs = positive_integer(
            path,
            table,
            "background_wait_timeout_secs",
            defaults.background_wait_timeout_secs,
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
        config.max_provider_processes = non_negative_integer(
            path,
            table,
            "max_provider_processes",
            defaults.max_provider_processes,
        )?;
        config.max_attachment_bytes = positive_integer(
            path,
            table,
            "max_attachment_bytes",
            defaults.max_attachment_bytes,
        )?;

        config.projects_directory =
            resolve_projects_directory(path, optional_path(path, table, "projects_directory")?)?;

        config.acp_registry_url = optional_string(path, table, "acp_registry_url")?;
        config.opencode_server_url = optional_string(path, table, "opencode_server_url")?;
        config.opencode_mcp =
            optional_mcp_policy(path, table, "opencode_mcp")?.unwrap_or(defaults.opencode_mcp);
        config.acp_agents = parse_acp_agents(path, table)?;
        config.sdk_bridge_enabled = optional_bool(path, table, "sdk_bridge_enabled")?
            .unwrap_or(defaults.sdk_bridge_enabled);
        config.sdk_bridge_path = match table.get("sdk_bridge_path") {
            None => None,
            Some(value) => Some(
                value
                    .as_str()
                    .ok_or_else(|| invalid(path, "key `sdk_bridge_path` must be a string"))
                    .map(PathBuf::from)?,
            ),
        };
        config.sdk_bridge_use_bundled_cli =
            optional_bool(path, table, "sdk_bridge_use_bundled_cli")?
                .unwrap_or(defaults.sdk_bridge_use_bundled_cli);
        config.lightweight_generation_timeout_secs = positive_integer(
            path,
            table,
            "lightweight_generation_timeout_secs",
            defaults.lightweight_generation_timeout_secs,
        )?;
        config.background_service_failure_wake =
            optional_service_failure_wake(path, table, "background_service_failure_wake")?
                .unwrap_or(defaults.background_service_failure_wake);

        Ok(config)
    }
}

/// Read one optional string key as a path, rejecting any other TOML type.
fn optional_path(path: &Path, table: &Table, key: &str) -> Result<Option<PathBuf>, CoreError> {
    optional_string(path, table, key).map(|value| value.map(PathBuf::from))
}

/// Resolve the directory newly initialized local projects are created under.
///
/// An explicitly configured value must be absolute, must not be a filesystem root, and must not
/// resolve inside the host data directory, the parent of the configuration file; any violation
/// fails startup closed. When the key is absent, `<home>/BraidProjects` is tried and kept when it
/// stays outside the host data directory, so a host with no usable candidate answers `None`
/// instead of refusing to start.
fn resolve_projects_directory(
    path: &Path,
    configured: Option<PathBuf>,
) -> Result<Option<PathBuf>, CoreError> {
    let data_dir = path
        .parent()
        .map(canonicalize_lenient)
        .unwrap_or_else(|| PathBuf::from("/"));

    match configured {
        Some(configured) => {
            if !configured.is_absolute() {
                return Err(invalid(
                    path,
                    "key `projects_directory` must be an absolute path",
                ));
            }
            if configured.parent().is_none() {
                return Err(invalid(
                    path,
                    "key `projects_directory` must not be a filesystem root",
                ));
            }
            let canonical = canonicalize_lenient(&configured);
            if canonical.starts_with(&data_dir) {
                return Err(invalid(
                    path,
                    "key `projects_directory` must not live inside the host data directory",
                ));
            }
            Ok(Some(canonical))
        }
        None => Ok(derived_projects_directory(&data_dir)),
    }
}

/// The default projects candidate when it stays outside `data_dir`.
fn derived_projects_directory(data_dir: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir().map(|home| canonicalize_lenient(&home));
    let name = "BraidProjects";
    home.map(|home| home.join(name))
        .filter(|candidate| !candidate.starts_with(data_dir))
}

/// Canonicalize `path`, resolving the longest existing ancestor when the tail does not exist yet.
fn canonicalize_lenient(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut missing = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&current) {
            let mut resolved = canonical;
            for part in missing.iter().rev() {
                resolved.push(part);
            }
            return resolved;
        }
        match (
            current.file_name().map(|name| name.to_owned()),
            current.parent(),
        ) {
            (Some(name), Some(parent)) => {
                missing.push(name);
                current = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Read the `pairing_allowed_hosts` allowlist, rejecting non-strings and blank entries.
fn parse_pairing_allowed_hosts(path: &Path, table: &Table) -> Result<Vec<String>, CoreError> {
    let Some(value) = table.get("pairing_allowed_hosts") else {
        return Ok(Vec::new());
    };
    let hosts = value.as_array().ok_or_else(|| {
        invalid(
            path,
            "key `pairing_allowed_hosts` must be an array of strings",
        )
    })?;
    let mut parsed = Vec::with_capacity(hosts.len());
    for host in hosts {
        let host = host
            .as_str()
            .ok_or_else(|| {
                invalid(
                    path,
                    "key `pairing_allowed_hosts` must contain only strings",
                )
            })?
            .trim();
        if host.is_empty() {
            return Err(invalid(
                path,
                "key `pairing_allowed_hosts` must not contain blank hosts",
            ));
        }
        parsed.push(host.to_owned());
    }
    Ok(parsed)
}

/// Read one optional string key, rejecting any other TOML type.
fn optional_string(path: &Path, table: &Table, key: &str) -> Result<Option<String>, CoreError> {
    match table.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(|text| Some(text.to_string()))
            .ok_or_else(|| invalid(path, &format!("key `{key}` must be a string"))),
    }
}

/// Read one optional boolean key, rejecting any other TOML type.
fn optional_bool(path: &Path, table: &Table, key: &str) -> Result<Option<bool>, CoreError> {
    match table.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| invalid(path, &format!("key `{key}` must be a boolean"))),
    }
}

/// Read the `opencode_mcp` policy, rejecting an unknown document string.
fn optional_mcp_policy(
    path: &Path,
    table: &Table,
    key: &str,
) -> Result<Option<OpenCodeMcpPolicy>, CoreError> {
    let Some(value) = table.get(key) else {
        return Ok(None);
    };
    value
        .clone()
        .try_into::<OpenCodeMcpPolicy>()
        .map(Some)
        .map_err(|_| {
            invalid(
                path,
                &format!("key `{key}` must be one of `remote_only`, `inherit` or `off`"),
            )
        })
}

/// Read the `background_service_failure_wake` policy, rejecting an unknown document string.
fn optional_service_failure_wake(
    path: &Path,
    table: &Table,
    key: &str,
) -> Result<Option<BackgroundTaskWakePolicy>, CoreError> {
    let Some(value) = table.get(key) else {
        return Ok(None);
    };
    match value.as_str() {
        Some("notify_only") => Ok(Some(BackgroundTaskWakePolicy::NotifyOnly)),
        Some("on_failure") => Ok(Some(BackgroundTaskWakePolicy::OnFailure)),
        Some(other) => Err(invalid(
            path,
            &format!("key `{key}` must be one of `notify_only` or `on_failure`, got `{other}`"),
        )),
        None => Err(invalid(
            path,
            &format!("key `{key}` must be a string (`notify_only` or `on_failure`)"),
        )),
    }
}

/// Read the `[[acp_agents]]` array, rejecting an entry that lacks `id`, `command` or well-typed
/// `args`. Unknown entry keys are ignored so a newer config file stays readable.
fn parse_acp_agents(path: &Path, table: &Table) -> Result<Vec<AcpAgentConfig>, CoreError> {
    let Some(value) = table.get("acp_agents") else {
        return Ok(Vec::new());
    };
    let agents = value
        .as_array()
        .ok_or_else(|| invalid(path, "key `acp_agents` must be an array of tables"))?;
    let mut parsed = Vec::with_capacity(agents.len());
    for agent in agents {
        let agent = agent
            .as_table()
            .ok_or_else(|| invalid(path, "key `acp_agents` must contain only tables"))?;
        let agent_id = required_string(path, agent, "acp_agents", "id")?;
        let command = required_string(path, agent, "acp_agents", "command")?;
        let mut args = Vec::new();
        if let Some(value) = agent.get("args") {
            let items = value.as_array().ok_or_else(|| {
                invalid(
                    path,
                    "each `acp_agents` entry needs `args` to be an array of strings",
                )
            })?;
            for item in items {
                args.push(
                    item.as_str()
                        .ok_or_else(|| {
                            invalid(
                                path,
                                "each `acp_agents` entry needs `args` to be an array of strings",
                            )
                        })?
                        .to_string(),
                );
            }
        }
        parsed.push(AcpAgentConfig {
            agent_id,
            command,
            args,
        });
    }
    Ok(parsed)
}

/// Read a required non-empty string field of one list entry.
fn required_string(path: &Path, table: &Table, list: &str, key: &str) -> Result<String, CoreError> {
    let value = table
        .get(key)
        .and_then(|value| value.as_str())
        .ok_or_else(|| invalid(path, &format!("each `{list}` entry needs a string `{key}`")))?;
    if value.is_empty() {
        return Err(invalid(
            path,
            &format!("each `{list}` entry needs a non-empty `{key}`"),
        ));
    }
    Ok(value.to_string())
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
fn non_negative_integer(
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
            &format!("key `{key}` must be a non-negative integer"),
        ));
    };
    if value < 0 {
        return Err(invalid(path, &format!("key `{key}` must not be negative")));
    }
    Ok(value as u64)
}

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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{HostConfig, OpenCodeMcpPolicy};

    /// Writes `contents` as the host config of a fresh data directory and loads it back.
    fn load(contents: &str) -> HostConfig {
        let dir = tempfile::tempdir().expect("tempdir");
        let path: PathBuf = dir.path().join("config.toml");
        std::fs::write(&path, contents).expect("write config");
        HostConfig::load_from(&path).expect("config should load")
    }

    #[test]
    fn pairing_allowed_hosts_defaults_to_empty_and_parses_a_list() {
        assert!(HostConfig::default().pairing_allowed_hosts.is_empty());
        assert!(load("").pairing_allowed_hosts.is_empty());
        let config =
            load("pairing_allowed_hosts = [\"192.168.1.10\", \"tailscale-node\", \"fd00::1\"]\n");
        assert_eq!(
            config.pairing_allowed_hosts,
            vec!["192.168.1.10", "tailscale-node", "fd00::1"]
        );
    }

    #[test]
    fn pairing_allowed_hosts_rejects_bad_shapes_and_blank_entries() {
        for contents in [
            "pairing_allowed_hosts = \"192.168.1.10\"\n",
            "pairing_allowed_hosts = [1]\n",
            "pairing_allowed_hosts = [\"\"]\n",
            "pairing_allowed_hosts = [\"   \"]\n",
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("config.toml");
            std::fs::write(&path, contents).expect("write config");
            let error = HostConfig::load_from(&path)
                .expect_err("invalid pairing_allowed_hosts must fail startup");
            assert!(
                error.to_string().contains("pairing_allowed_hosts"),
                "the error must name the rejected key: {error}"
            );
        }
    }

    #[test]
    fn events_retention_days_defaults_to_thirty_and_accepts_zero_to_disable() {
        assert_eq!(HostConfig::default().events_retention_days, 30);
        assert_eq!(load("").events_retention_days, 30);
        assert_eq!(load("events_retention_days = 0\n").events_retention_days, 0);
        assert_eq!(
            load("events_retention_days = 14\n").events_retention_days,
            14
        );
        for contents in [
            "events_retention_days = -1\n",
            "events_retention_days = \"30\"\n",
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("config.toml");
            std::fs::write(&path, contents).expect("write config");
            let error = HostConfig::load_from(&path).expect_err("bad retention must fail");
            assert!(error.to_string().contains("events_retention_days"));
        }
    }

    #[test]
    fn max_provider_processes_defaults_to_unlimited_and_accepts_positive_limits() {
        assert_eq!(HostConfig::default().max_provider_processes, 0);
        assert_eq!(load("").max_provider_processes, 0);
        assert_eq!(
            load("max_provider_processes = 6\n").max_provider_processes,
            6
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "max_provider_processes = -1\n").expect("write config");
        let error = HostConfig::load_from(&path).expect_err("negative limit must fail");
        assert!(error.to_string().contains("max_provider_processes"));
    }

    #[test]
    fn opencode_mcp_defaults_to_remote_only() {
        assert_eq!(
            HostConfig::default().opencode_mcp,
            OpenCodeMcpPolicy::RemoteOnly
        );
        assert_eq!(
            load("").opencode_mcp,
            OpenCodeMcpPolicy::RemoteOnly,
            "an absent key must keep the remote-only default"
        );
    }

    #[test]
    fn opencode_mcp_parses_every_documented_value() {
        for (document, expected) in [
            ("remote_only", OpenCodeMcpPolicy::RemoteOnly),
            ("inherit", OpenCodeMcpPolicy::Inherit),
            ("off", OpenCodeMcpPolicy::Off),
        ] {
            let config = load(&format!("opencode_mcp = \"{document}\"\n"));
            assert_eq!(config.opencode_mcp, expected, "`{document}` must parse");
        }
    }

    #[test]
    fn background_service_failure_wake_defaults_to_notify_only_and_parses_both_values() {
        use braid_protocol::domain::BackgroundTaskWakePolicy;

        assert_eq!(
            HostConfig::default().background_service_failure_wake,
            BackgroundTaskWakePolicy::NotifyOnly
        );
        assert_eq!(
            load("").background_service_failure_wake,
            BackgroundTaskWakePolicy::NotifyOnly
        );
        assert_eq!(
            load("background_service_failure_wake = \"notify_only\"\n")
                .background_service_failure_wake,
            BackgroundTaskWakePolicy::NotifyOnly
        );
        assert_eq!(
            load("background_service_failure_wake = \"on_failure\"\n")
                .background_service_failure_wake,
            BackgroundTaskWakePolicy::OnFailure
        );
    }

    #[test]
    fn background_service_failure_wake_rejects_unknown_values() {
        for contents in [
            "background_service_failure_wake = \"always\"\n",
            "background_service_failure_wake = \"on_completion\"\n",
            "background_service_failure_wake = 1\n",
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("config.toml");
            std::fs::write(&path, contents).expect("write config");
            let error = HostConfig::load_from(&path).expect_err("unknown policy must fail startup");
            assert!(
                error
                    .to_string()
                    .contains("background_service_failure_wake"),
                "the error must name the rejected key: {error}"
            );
        }
    }

    #[test]
    fn opencode_mcp_rejects_an_unknown_value() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "opencode_mcp = \"everywhere\"\n").expect("write config");
        let error = HostConfig::load_from(&path).expect_err("unknown policy must fail startup");
        assert!(
            error.to_string().contains("opencode_mcp"),
            "the error must name the rejected key: {error}"
        );
    }
}
