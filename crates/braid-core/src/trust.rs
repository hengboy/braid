//! Untrusted workspace Quick Action configuration, its `cwd` containment and the on-disk trust store.
//!
//! `.braid/config.toml` lives inside a repository the host does not own, so everything here treats
//! it as hostile input: the declared permission is clamped to `supervised`, a document that fails
//! to parse or carries a wrong type yields zero actions, and an action whose `cwd` leaves the
//! workspace root is dropped with a warning instead of executed.
//!
//! Trust is recorded per `(canonical project root, action id)` as the digest of one canonical
//! command description. Mutating that digest invalidates the record, so editing a command always
//! re-asks the operator. The store is a `0600` JSON file guarded by an advisory file lock and
//! replaced atomically, which keeps concurrent resolutions from losing an entry.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Component, Path, PathBuf};

use braid_protocol::domain::{
    PermissionMode, QuickActionCommand, QuickActionTrustStatus, TrustWarning, WorktreeSetupStartup,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::CoreError;

/// Name of the workspace configuration file inside a worktree's `.braid` directory.
const CONFIG_FILE: &str = "config.toml";

/// Largest number of entries a `[worktree]` path list may declare.
const MAX_WORKTREE_PATH_ENTRIES: usize = 100;

/// Normalized `[worktree]` bootstrap configuration of one workspace.
#[derive(Clone, Debug, PartialEq)]
pub struct WorktreeBootstrapConfig {
    /// Relative gitignored files/directories copied from the primary checkout.
    pub copy: Vec<String>,
    /// Relative gitignored directories symlinked from the primary checkout.
    pub shared_directories: Vec<String>,
    /// Whether the first message waits for setup actions before dispatching.
    pub setup_startup: WorktreeSetupStartup,
}

impl Default for WorktreeBootstrapConfig {
    fn default() -> Self {
        Self {
            copy: Vec::new(),
            shared_directories: Vec::new(),
            setup_startup: WorktreeSetupStartup::Wait,
        }
    }
}

/// Everything the host derives from one workspace's untrusted `config.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceConfig {
    /// Permission mode after clamping; never `full_access`.
    pub permission_mode: PermissionMode,
    /// Every declared command in file order, tagged by `action_id`.
    pub actions: Vec<QuickActionCommand>,
    /// Action identifiers declared under `setup_actions`.
    pub setup_action_ids: Vec<String>,
    /// Action identifiers declared under `archive_actions`.
    pub archive_action_ids: Vec<String>,
    /// Normalized worktree bootstrap configuration.
    pub worktree: WorktreeBootstrapConfig,
    /// Fail-safe remarks raised while reading the file.
    pub warnings: Vec<TrustWarning>,
    /// Whether the file could not be read or parsed at all.
    ///
    /// A malformed document yields no actions and no usable configuration, which callers must treat
    /// as a hard refusal rather than as a file that merely declared nothing.
    pub parse_failed: bool,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            permission_mode: PermissionMode::Supervised,
            actions: Vec::new(),
            setup_action_ids: Vec::new(),
            archive_action_ids: Vec::new(),
            worktree: WorktreeBootstrapConfig::default(),
            warnings: Vec::new(),
            parse_failed: false,
        }
    }
}

impl WorkspaceConfig {
    /// Whether `action_id` was declared as a setup action.
    pub fn is_setup_action(&self, action_id: &str) -> bool {
        self.setup_action_ids
            .iter()
            .any(|declared| declared == action_id)
    }

    /// Whether `action_id` was declared as an archive action.
    pub fn is_archive_action(&self, action_id: &str) -> bool {
        self.archive_action_ids
            .iter()
            .any(|declared| declared == action_id)
    }

    /// Group every declared command by its `action_id`, preserving first-seen order.
    pub fn commands_by_action(
        &self,
        action_ids: &[String],
    ) -> Vec<(String, Vec<QuickActionCommand>)> {
        let mut groups: Vec<(String, Vec<QuickActionCommand>)> = Vec::new();
        for action_id in action_ids {
            if groups.iter().any(|(existing, _)| existing == action_id) {
                continue;
            }
            let commands: Vec<QuickActionCommand> = self
                .actions
                .iter()
                .filter(|command| &command.action_id == action_id)
                .cloned()
                .collect();
            if !commands.is_empty() {
                groups.push((action_id.clone(), commands));
            }
        }
        groups
    }
}

/// Read `<workspace root>/.braid/config.toml` with fail-safe semantics.
///
/// A missing file is an empty configuration. A malformed document, a wrong value type, an
/// unrepresentable permission mode or an escaping action `cwd` never fails the caller: the result
/// stays `supervised`, the offending actions are dropped, and a [`TrustWarning`] explains why.
pub fn parse_workspace_config(path: &Path) -> WorkspaceConfig {
    let mut config = WorkspaceConfig::default();
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return config,
        Err(error) => {
            config.parse_failed = true;
            config.warnings.push(warning(
                "",
                format!("workspace config could not be read: {error}"),
            ));
            return config;
        }
    };

    let raw: RawWorkspaceConfig = match toml::from_str(&contents) {
        Ok(raw) => raw,
        Err(error) => {
            config.parse_failed = true;
            config.warnings.push(warning(
                "",
                format!("workspace config is not valid: {error}"),
            ));
            return config;
        }
    };

    if let Some(declared) = raw.permission_mode.as_deref()
        && declared != PermissionMode::Supervised.as_str()
    {
        config.warnings.push(warning(
            "",
            format!("permission mode `{declared}` was clamped to supervised"),
        ));
    }

    let root = path.parent().and_then(Path::parent).map(Path::to_path_buf);
    collect_actions(
        &mut config,
        root.as_deref(),
        raw.setup_actions,
        ActionDeclaration::Setup,
        path,
    );
    collect_actions(
        &mut config,
        root.as_deref(),
        raw.archive_actions,
        ActionDeclaration::Archive,
        path,
    );
    collect_actions(
        &mut config,
        root.as_deref(),
        raw.quick_actions,
        ActionDeclaration::Quick,
        path,
    );
    config.worktree = parse_worktree_config(raw.worktree, &mut config.warnings);
    config
}

/// Read the hostile `[worktree]` table fail-safe: invalid entries are dropped with a warning.
fn parse_worktree_config(
    raw: Option<RawWorktreeConfig>,
    warnings: &mut Vec<TrustWarning>,
) -> WorktreeBootstrapConfig {
    let Some(raw) = raw else {
        return WorktreeBootstrapConfig::default();
    };
    let copy = parse_worktree_path_list(raw.copy, "copy", warnings);
    let shared_directories =
        parse_worktree_path_list(raw.shared_directories, "shared_directories", warnings);
    let setup_startup = match raw.setup_startup {
        None => WorktreeSetupStartup::Wait,
        Some(toml::Value::String(value)) => match value.as_str() {
            "wait" => WorktreeSetupStartup::Wait,
            "immediate" => WorktreeSetupStartup::Immediate,
            other => {
                warnings.push(warning(
                    "",
                    format!("worktree setup_startup `{other}` is invalid and fell back to wait"),
                ));
                WorktreeSetupStartup::Wait
            }
        },
        Some(_) => {
            warnings.push(warning(
                "",
                "worktree setup_startup must be a string; fell back to wait",
            ));
            WorktreeSetupStartup::Wait
        }
    };
    WorktreeBootstrapConfig {
        copy,
        shared_directories,
        setup_startup,
    }
}

fn parse_worktree_path_list(
    raw: Option<toml::Value>,
    field: &str,
    warnings: &mut Vec<TrustWarning>,
) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let toml::Value::Array(entries) = raw else {
        warnings.push(warning(
            "",
            format!("worktree {field} must be an array of relative paths"),
        ));
        return Vec::new();
    };
    let mut accepted = Vec::new();
    for entry in entries {
        let Some(text) = entry.as_str() else {
            warnings.push(warning(
                "",
                format!("worktree {field} entry was dropped because it is not a string"),
            ));
            continue;
        };
        match validate_worktree_path(text) {
            Ok(normalized) => {
                if accepted.iter().any(|existing| existing == &normalized) {
                    continue;
                }
                if accepted.len() >= MAX_WORKTREE_PATH_ENTRIES {
                    warnings.push(warning(
                        "",
                        format!(
                            "worktree {field} exceeds the {MAX_WORKTREE_PATH_ENTRIES}-entry cap; entry `{text}` was dropped"
                        ),
                    ));
                    continue;
                }
                accepted.push(normalized);
            }
            Err(message) => warnings.push(warning(
                "",
                format!("worktree {field} entry `{text}` was dropped: {message}"),
            )),
        }
    }
    accepted
}

/// Validate and normalize one worktree bootstrap relative path.
///
/// The path must be non-empty, relative, free of `..`, NUL and `.git` segments. The returned value
/// is the `/`-separated normalized form.
pub fn validate_worktree_path(path: &str) -> Result<String, String> {
    if path.trim().is_empty() {
        return Err("path must not be empty".to_owned());
    }
    if path.contains('\0') {
        return Err("path must not contain NUL bytes".to_owned());
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err("path must be relative".to_owned());
    }
    let mut segments = Vec::new();
    for component in candidate.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(segment) => {
                let text = segment.to_string_lossy();
                if text.is_empty() {
                    return Err("path has an empty segment".to_owned());
                }
                if text.eq_ignore_ascii_case(".git") {
                    return Err("path must not contain a .git segment".to_owned());
                }
                segments.push(text.into_owned());
            }
            Component::ParentDir => return Err("path must not contain `..`".to_owned()),
            Component::RootDir | Component::Prefix(_) => {
                return Err("path must be relative".to_owned());
            }
        }
    }
    if segments.is_empty() {
        return Err("path must name an entry inside the workspace".to_owned());
    }
    Ok(segments.join("/"))
}

/// Path of the configuration file inside a workspace root.
pub fn workspace_config_path(root: &Path) -> PathBuf {
    root.join(".braid").join(CONFIG_FILE)
}

/// Resolve an action `cwd` strictly inside `root`, or explain why it is refused.
///
/// The path must be relative, free of `..` components and NUL bytes, and must still resolve inside
/// the canonical workspace root after symlinks are followed. The returned path is the canonical
/// directory a command may run in.
pub fn validate_action_cwd(root: &Path, cwd: &str) -> Result<PathBuf, TrustWarning> {
    if cwd.is_empty() {
        return Err(warning("", "action cwd must not be empty"));
    }
    if cwd.contains('\0') {
        return Err(warning("", "action cwd must not contain NUL bytes"));
    }
    let relative = Path::new(cwd);
    if relative.is_absolute() {
        return Err(warning(
            "",
            format!("action cwd `{cwd}` must be relative to the workspace"),
        ));
    }
    if relative
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(warning(
            "",
            format!("action cwd `{cwd}` must not traverse out of the workspace"),
        ));
    }

    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let resolved = canonical_root
        .join(relative)
        .canonicalize()
        .map_err(|_| warning("", format!("action cwd `{cwd}` does not resolve")))?;
    if !resolved.starts_with(&canonical_root) {
        return Err(warning(
            "",
            format!("action cwd `{cwd}` resolves outside the workspace"),
        ));
    }
    Ok(resolved)
}

/// Canonical SHA-256 of an action and its normalized commands.
///
/// Only the fields a command actually runs with participate: the command text, its argument
/// vector, the relative `cwd` and the environment. Environment keys are ordered, so reordering the
/// file cannot change the digest while changing any value does.
pub fn canonical_sha256(action_id: &str, commands: &[QuickActionCommand]) -> String {
    let normalized: Vec<CanonicalCommand<'_>> = commands
        .iter()
        .map(|command| CanonicalCommand {
            command: &command.command,
            args: &command.args,
            cwd: &command.cwd,
            env: &command.env,
        })
        .collect();
    let payload = serde_json::to_vec(&(action_id, normalized)).unwrap_or_default();
    hex::encode(Sha256::digest(&payload))
}

/// Host-side trust records for repository Quick Actions.
///
/// The store is keyed by canonical project root and action identifier, and holds exactly one
/// digest per key: re-trusting overwrites the previous digest, so an earlier command variant
/// reports `hash_changed` instead of staying silently trusted.
#[derive(Clone, Debug)]
pub struct TrustStore {
    path: PathBuf,
}

impl TrustStore {
    /// Open the store at `path`; the file is created on the first trusted action.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Path of the persisted JSON document.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Compare a command digest against the recorded trust for one action.
    pub fn status(
        &self,
        project_root: &Path,
        action_id: &str,
        command_sha256: &str,
    ) -> Result<QuickActionTrustStatus, CoreError> {
        let root = canonical_root(project_root);
        let _lock = self.lock_shared()?;
        let store = self.read()?;
        Ok(match store.find(&root, action_id) {
            None => QuickActionTrustStatus::Untrusted,
            Some(entry) if entry.command_sha256 == command_sha256 => {
                QuickActionTrustStatus::Trusted
            }
            Some(_) => QuickActionTrustStatus::HashChanged,
        })
    }

    /// Record `command_sha256` as the trusted digest of one action, replacing any earlier digest.
    pub fn trust(
        &self,
        project_root: &Path,
        action_id: &str,
        command_sha256: &str,
    ) -> Result<(), CoreError> {
        let root = canonical_root(project_root);
        let _lock = self.lock_exclusive()?;
        let mut store = self.read()?;
        store
            .entries
            .retain(|entry| !(entry.project_root == root && entry.action_id.as_str() == action_id));
        store.entries.push(TrustEntry {
            project_root: root,
            action_id: action_id.to_string(),
            command_sha256: command_sha256.to_string(),
        });
        self.write(&store)
    }

    /// Remove any recorded trust for one action so its next run requires approval again.
    pub fn untrust(&self, project_root: &Path, action_id: &str) -> Result<(), CoreError> {
        let root = canonical_root(project_root);
        let _lock = self.lock_exclusive()?;
        let mut store = self.read()?;
        let before = store.entries.len();
        store
            .entries
            .retain(|entry| !(entry.project_root == root && entry.action_id.as_str() == action_id));
        if store.entries.len() != before {
            self.write(&store)?;
        }
        Ok(())
    }

    fn read(&self) -> Result<TrustFile, CoreError> {
        match std::fs::read_to_string(&self.path) {
            Ok(contents) => Ok(serde_json::from_str(&contents)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(TrustFile::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn write(&self, store: &TrustFile) -> Result<(), CoreError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = self.path.with_extension("json.tmp");
        std::fs::write(&temp, serde_json::to_vec(store)?)?;
        restrict_permissions(&temp)?;
        std::fs::rename(&temp, &self.path)?;
        Ok(())
    }

    fn lock_shared(&self) -> Result<File, CoreError> {
        let file = self.open_lock_file()?;
        file.lock_shared()?;
        Ok(file)
    }

    fn lock_exclusive(&self) -> Result<File, CoreError> {
        let file = self.open_lock_file()?;
        file.lock_exclusive()?;
        Ok(file)
    }

    fn open_lock_file(&self) -> Result<File, CoreError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Ok(OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("json.lock"))?)
    }
}

#[derive(Deserialize)]
struct RawWorkspaceConfig {
    #[serde(default)]
    permission_mode: Option<String>,
    #[serde(default)]
    setup_actions: Option<Vec<RawAction>>,
    #[serde(default)]
    archive_actions: Option<Vec<RawAction>>,
    #[serde(default)]
    quick_actions: Option<Vec<RawAction>>,
    #[serde(default)]
    worktree: Option<RawWorktreeConfig>,
}

#[derive(Deserialize)]
struct RawWorktreeConfig {
    #[serde(default)]
    copy: Option<toml::Value>,
    #[serde(default)]
    shared_directories: Option<toml::Value>,
    #[serde(default)]
    setup_startup: Option<toml::Value>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionDeclaration {
    Setup,
    Archive,
    Quick,
}

#[derive(Deserialize)]
struct RawAction {
    action_id: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    env: Option<BTreeMap<String, String>>,
}

#[derive(Serialize)]
struct CanonicalCommand<'a> {
    command: &'a str,
    args: &'a [String],
    cwd: &'a str,
    env: &'a BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, Default)]
struct TrustFile {
    #[serde(default = "store_version")]
    version: u32,
    #[serde(default)]
    entries: Vec<TrustEntry>,
}

impl TrustFile {
    fn find(&self, project_root: &str, action_id: &str) -> Option<&TrustEntry> {
        self.entries
            .iter()
            .find(|entry| entry.project_root == project_root && entry.action_id == action_id)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct TrustEntry {
    project_root: String,
    action_id: String,
    command_sha256: String,
}

fn store_version() -> u32 {
    1
}

fn collect_actions(
    config: &mut WorkspaceConfig,
    root: Option<&Path>,
    declared: Option<Vec<RawAction>>,
    declaration: ActionDeclaration,
    path: &Path,
) {
    for raw in declared.unwrap_or_default() {
        if raw.command.trim().is_empty() {
            config.warnings.push(warning(
                &raw.action_id,
                format!(
                    "action `{}` in {} declares no command",
                    raw.action_id,
                    path.display()
                ),
            ));
            continue;
        }
        if let Some(env) = &raw.env
            && let Some(key) = env.keys().find(|key| !is_valid_env_key(key))
        {
            config.warnings.push(warning(
                &raw.action_id,
                format!(
                    "action `{}` declares an invalid environment key `{key}`",
                    raw.action_id
                ),
            ));
            continue;
        }
        let cwd = raw.cwd.unwrap_or_else(|| ".".to_string());
        if let Some(root) = root
            && validate_action_cwd(root, &cwd).is_err()
        {
            config.warnings.push(warning(
                &raw.action_id,
                format!("action `{}` has an unusable cwd `{cwd}`", raw.action_id),
            ));
            continue;
        }
        match declaration {
            ActionDeclaration::Setup => config.setup_action_ids.push(raw.action_id.clone()),
            ActionDeclaration::Archive => config.archive_action_ids.push(raw.action_id.clone()),
            ActionDeclaration::Quick => {}
        }
        config.actions.push(QuickActionCommand {
            action_id: raw.action_id,
            command: raw.command,
            args: raw.args,
            cwd,
            env: raw.env.unwrap_or_default(),
        });
    }
}

/// Whether `key` is a portable shell identifier an environment variable may use.
pub fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn canonical_root(project_root: &Path) -> String {
    project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf())
        .to_string_lossy()
        .to_string()
}

fn warning(action_id: &str, message: impl Into<String>) -> TrustWarning {
    TrustWarning {
        action_id: action_id.to_string(),
        message: message.into(),
    }
}

fn restrict_permissions(path: &Path) -> Result<(), CoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}
