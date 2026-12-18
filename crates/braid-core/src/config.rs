//! Optional host configuration loaded from `<data dir>/config.toml`.
//!
//! Every key is optional. A missing file or a missing key falls back to the documented default,
//! while a malformed document, a value of the wrong type, an interval/timeout of zero or an
//! unsafe worktree root fails closed: a zero quota would disarm a bound and a relative or
//! filesystem-root worktree directory would place managed checkouts outside the host's own
//! state, so startup must refuse either rather than run it. Unknown keys are ignored so a newer
//! config file stays readable. The allowed project roots must name existing directories: a root
//! that is empty, relative, a filesystem root or missing would expose unrelated parts of the
//! filesystem, so it is refused too.

use std::path::{Path, PathBuf};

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

/// How a path typed into the composer is confirmed before it becomes a session grant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplicitPathBehavior {
    /// Offer a removable pill in the composer that the operator submits with the message.
    #[default]
    ComposerPill,
    /// Always open the confirmation modal.
    AlwaysModal,
}

/// One operator-defined directory offered as a one-click path grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolationQuickPreset {
    /// Identifier reported on the wire, derived from `label` when the file omits `id`.
    pub preset_id: String,
    /// Operator-facing name shown beside the built-in directories.
    pub label: String,
    /// Absolute directory the preset grants.
    pub path: PathBuf,
}

/// Per-host workspace isolation posture from the `[isolation]` section.
///
/// Every key is optional; an absent section keeps the defaults below so an existing config file
/// runs under the strict sandbox with the composer-pill path confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolationConfig {
    /// Enforce the OS sandbox for provider subprocesses.
    pub enabled: bool,
    /// Refuse to start a sandboxed turn when no OS backend is available.
    pub fail_closed: bool,
    /// Extra read-only toolchain roots.
    pub extra_readonly_toolchains: Vec<PathBuf>,
    /// Extra absolute paths denied to every session.
    pub extra_hard_deny_paths: Vec<PathBuf>,
    /// How a path typed in the composer is confirmed.
    pub explicit_path_behavior: ExplicitPathBehavior,
    /// Operator-defined quick presets shown beside the built-in directories.
    pub quick_presets: Vec<IsolationQuickPreset>,
    /// Reject updates to the host-level default access scope for new sessions.
    pub access_scope_defaults_locked: bool,
}

impl Default for IsolationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            fail_closed: false,
            extra_readonly_toolchains: Vec::new(),
            extra_hard_deny_paths: Vec::new(),
            explicit_path_behavior: ExplicitPathBehavior::default(),
            quick_presets: Vec::new(),
            access_scope_defaults_locked: false,
        }
    }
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
    /// Canonical directories a remote directory browser may read; the home directory by default.
    pub allowed_project_roots: Vec<PathBuf>,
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
    /// Workspace isolation posture of this host.
    pub isolation: IsolationConfig,
    /// Whether the Claude SDK bridge integration is enabled.
    pub sdk_bridge_enabled: bool,
    /// Override for the Claude SDK bridge executable.
    pub sdk_bridge_path: Option<PathBuf>,
    /// Whether the bridge should use the CLI bundled with the host.
    pub sdk_bridge_use_bundled_cli: bool,
    /// Timeout for a lightweight generation request, in seconds.
    pub lightweight_generation_timeout_secs: u64,
}

impl Default for HostConfig {
    fn default() -> Self {
        let allowed_project_roots = default_allowed_project_roots();
        let projects_directory = derived_projects_directory(
            &allowed_project_roots,
            &canonicalize_lenient(&crate::storage::default_data_dir()),
        );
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
            allowed_project_roots,
            projects_directory,
            acp_registry_url: None,
            opencode_server_url: None,
            opencode_mcp: OpenCodeMcpPolicy::default(),
            acp_agents: Vec::new(),
            isolation: IsolationConfig::default(),
            sdk_bridge_enabled: false,
            sdk_bridge_path: None,
            sdk_bridge_use_bundled_cli: false,
            lightweight_generation_timeout_secs: 15,
        }
    }
}

/// The canonical home directory, or nothing when it cannot be resolved.
///
/// An empty default list is deliberate: consumers reject a configuration with no allowed root, so
/// an unresolvable home fails startup closed instead of exposing the whole filesystem.
fn default_allowed_project_roots() -> Vec<PathBuf> {
    dirs::home_dir()
        .and_then(|home| std::fs::canonicalize(home).ok())
        .filter(|home| home.is_dir())
        .map(|home| vec![home])
        .unwrap_or_default()
}

impl HostConfig {
    /// Built-in defaults, including the canonical home directory as the only allowed root.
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
                let mut config = HostConfig::default();
                config.allowed_project_roots = resolve_project_roots(
                    path,
                    "allowed_project_roots",
                    config.allowed_project_roots,
                )?;
                config.projects_directory =
                    resolve_projects_directory(path, &config.allowed_project_roots, None)?;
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

        if let Some(value) = table.get("allowed_project_roots") {
            let roots = value.as_array().ok_or_else(|| {
                invalid(
                    path,
                    "key `allowed_project_roots` must be an array of strings",
                )
            })?;
            let mut parsed = Vec::with_capacity(roots.len());
            for root in roots {
                parsed.push(
                    root.as_str()
                        .ok_or_else(|| {
                            invalid(
                                path,
                                "key `allowed_project_roots` must contain only strings",
                            )
                        })
                        .map(PathBuf::from)?,
                );
            }
            config.allowed_project_roots = parsed;
        }
        config.allowed_project_roots =
            resolve_project_roots(path, "allowed_project_roots", config.allowed_project_roots)?;
        config.projects_directory = resolve_projects_directory(
            path,
            &config.allowed_project_roots,
            optional_path(path, table, "projects_directory")?,
        )?;

        config.acp_registry_url = optional_string(path, table, "acp_registry_url")?;
        config.opencode_server_url = optional_string(path, table, "opencode_server_url")?;
        config.opencode_mcp =
            optional_mcp_policy(path, table, "opencode_mcp")?.unwrap_or(defaults.opencode_mcp);
        config.acp_agents = parse_acp_agents(path, table)?;
        config.isolation = parse_isolation(path, table)?;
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

        Ok(config)
    }
}

/// Read one optional string key as a path, rejecting any other TOML type.
fn optional_path(path: &Path, table: &Table, key: &str) -> Result<Option<PathBuf>, CoreError> {
    optional_string(path, table, key).map(|value| value.map(PathBuf::from))
}

/// Resolve the directory newly initialized local projects are created under.
///
/// An explicitly configured value must be absolute, must not be a filesystem root, and must resolve
/// inside one of `allowed_project_roots` while neither equalling nor living inside the host data
/// directory, the parent of the configuration file; any violation fails startup closed. When the
/// key is absent, `<home>/BraidProjects` and then `<first allowed root>/BraidProjects` are tried and
/// the first candidate that satisfies the same containment rules is kept, so a host with no usable
/// candidate answers `None` instead of refusing to start.
fn resolve_projects_directory(
    path: &Path,
    allowed_roots: &[PathBuf],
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
            if !allowed_roots.iter().any(|root| canonical.starts_with(root)) {
                return Err(invalid(
                    path,
                    "key `projects_directory` must live inside an allowed project root",
                ));
            }
            Ok(Some(canonical))
        }
        None => Ok(derived_projects_directory(allowed_roots, &data_dir)),
    }
}

/// The first default projects candidate that stays inside an allowed root and outside `data_dir`.
fn derived_projects_directory(allowed_roots: &[PathBuf], data_dir: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir().map(|home| canonicalize_lenient(&home));
    let name = "BraidProjects";
    let mut candidates: Vec<PathBuf> = home.map(|home| home.join(name)).into_iter().collect();
    if let Some(first) = allowed_roots.first() {
        candidates.push(first.join(name));
    }
    candidates.into_iter().find(|candidate| {
        !candidate.starts_with(data_dir)
            && allowed_roots.iter().any(|root| candidate.starts_with(root))
    })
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

/// Validate and canonicalize the directories a remote browser may read.
///
/// Every root must be an absolute existing directory that is not a filesystem root, and at least
/// one root must remain; the canonical paths keep the configured order.
fn resolve_project_roots(
    path: &Path,
    key: &str,
    roots: Vec<PathBuf>,
) -> Result<Vec<PathBuf>, CoreError> {
    if roots.is_empty() {
        return Err(invalid(
            path,
            &format!("key `{key}` must contain at least one directory"),
        ));
    }
    let mut resolved = Vec::with_capacity(roots.len());
    for root in roots {
        if !root.is_absolute() {
            return Err(invalid(
                path,
                &format!("key `{key}` must contain only absolute paths"),
            ));
        }
        if root.parent().is_none() {
            return Err(invalid(
                path,
                &format!("key `{key}` must not contain a filesystem root"),
            ));
        }
        let canonical = std::fs::canonicalize(&root).map_err(|error| {
            invalid(
                path,
                &format!("key `{key}` entry {} must exist: {error}", root.display()),
            )
        })?;
        if !canonical.is_dir() {
            return Err(invalid(
                path,
                &format!("key `{key}` entry {} must be a directory", root.display()),
            ));
        }
        resolved.push(canonical);
    }
    Ok(resolved)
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

/// Read the `[isolation]` section, rejecting a wrong-typed value and an unknown document string.
///
/// An absent section keeps every default; unknown keys inside the section are ignored so a newer
/// config file stays readable.
fn parse_isolation(path: &Path, table: &Table) -> Result<IsolationConfig, CoreError> {
    let Some(value) = table.get("isolation") else {
        return Ok(IsolationConfig::default());
    };
    let isolation = value
        .as_table()
        .ok_or_else(|| invalid(path, "key `isolation` must be a table"))?;
    let defaults = IsolationConfig::default();
    let mut config = defaults.clone();
    config.enabled = isolation_bool(path, isolation, "enabled")?.unwrap_or(defaults.enabled);
    config.fail_closed =
        isolation_bool(path, isolation, "fail_closed")?.unwrap_or(defaults.fail_closed);
    if let Some(paths) = isolation_path_list(path, isolation, "extra_readonly_toolchains")? {
        config.extra_readonly_toolchains = paths;
    }
    if let Some(paths) = isolation_path_list(path, isolation, "extra_hard_deny_paths")? {
        config.extra_hard_deny_paths = paths;
    }
    if let Some(value) = isolation.get("explicit_path_behavior") {
        let raw = value.as_str().ok_or_else(|| {
            invalid(
                path,
                "key `isolation.explicit_path_behavior` must be a string",
            )
        })?;
        config.explicit_path_behavior = match raw {
            "composer_pill" => ExplicitPathBehavior::ComposerPill,
            "always_modal" => ExplicitPathBehavior::AlwaysModal,
            _ => {
                return Err(invalid(
                    path,
                    "key `isolation.explicit_path_behavior` must be `composer_pill` or \
                     `always_modal`",
                ));
            }
        };
    }
    config.quick_presets = parse_quick_presets(path, isolation)?;
    config.access_scope_defaults_locked =
        isolation_bool(path, isolation, "access_scope_defaults_locked")?
            .unwrap_or(defaults.access_scope_defaults_locked);
    Ok(config)
}

/// Read one optional boolean key of the `[isolation]` section.
fn isolation_bool(path: &Path, table: &Table, key: &str) -> Result<Option<bool>, CoreError> {
    match table.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or_else(|| invalid(path, &format!("key `isolation.{key}` must be a boolean"))),
    }
}

/// Read one `[isolation]` array of absolute paths, keeping the configured order.
fn isolation_path_list(
    path: &Path,
    table: &Table,
    key: &str,
) -> Result<Option<Vec<PathBuf>>, CoreError> {
    let Some(value) = table.get(key) else {
        return Ok(None);
    };
    let name = format!("isolation.{key}");
    let items = value
        .as_array()
        .ok_or_else(|| invalid(path, &format!("key `{name}` must be an array of strings")))?;
    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        parsed.push(absolute_directory(path, &name, item)?);
    }
    Ok(Some(parsed))
}

/// Read the `[isolation] quick_presets` array, rejecting an entry without `label` or `path`.
///
/// Unknown entry keys are ignored; a missing `id` is derived from the label.
fn parse_quick_presets(path: &Path, table: &Table) -> Result<Vec<IsolationQuickPreset>, CoreError> {
    let Some(value) = table.get("quick_presets") else {
        return Ok(Vec::new());
    };
    let presets = value.as_array().ok_or_else(|| {
        invalid(
            path,
            "key `isolation.quick_presets` must be an array of tables",
        )
    })?;
    let mut parsed = Vec::with_capacity(presets.len());
    for preset in presets {
        let preset = preset.as_table().ok_or_else(|| {
            invalid(
                path,
                "key `isolation.quick_presets` must contain only tables",
            )
        })?;
        let label = required_string(path, preset, "isolation.quick_presets", "label")?;
        let preset_id = match preset.get("id") {
            Some(value) => value
                .as_str()
                .ok_or_else(|| {
                    invalid(
                        path,
                        "each `isolation.quick_presets` entry needs a string `id`",
                    )
                })?
                .to_string(),
            None => preset_id_from_label(&label),
        };
        let preset_path = preset
            .get("path")
            .ok_or_else(|| {
                invalid(
                    path,
                    "each `isolation.quick_presets` entry needs a string `path`",
                )
            })
            .and_then(|value| absolute_directory(path, "isolation.quick_presets.path", value))?;
        parsed.push(IsolationQuickPreset {
            preset_id,
            label,
            path: preset_path,
        });
    }
    Ok(parsed)
}

/// Derive a stable preset identifier from its label: lowercase alphanumerics, other runs a dash.
fn preset_id_from_label(label: &str) -> String {
    let mut id = String::with_capacity(label.len());
    for character in label.chars() {
        if character.is_alphanumeric() {
            id.extend(character.to_lowercase());
        } else if !id.is_empty() && !id.ends_with('-') {
            id.push('-');
        }
    }
    while id.ends_with('-') {
        id.pop();
    }
    id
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
