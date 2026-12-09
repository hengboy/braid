//! Behavior tests for host configuration validation, the registered optional host integrations and
//! the filesystem sandbox used by the remote directory browser.
//!
//! These tests exercise only public interfaces with real temporary files and directories.

use std::path::{Path, PathBuf};

use braid_core::config::{AcpAgentConfig, HostConfig};
use braid_core::fs_sandbox::{FsSandbox, FsSandboxError, validate_project_branch};
use braid_protocol::http::{FsListEntryKind, FsListResponse};

/// Quote a path for TOML, escaping backslashes so Windows paths stay literal.
fn quoted_path(path: &Path) -> String {
    format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\"))
}

fn write_config(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(&path, body).expect("write config.toml");
    path
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("UTF-8 test path")
}

fn root_with_entries(name: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("temporary root");
    let root = std::fs::canonicalize(dir.path().join(name).tap(|p| {
        std::fs::create_dir(p).expect("create configured root");
    }))
    .expect("canonicalize configured root");
    (dir, root)
}

// Small local extension so the fixture helper keeps a single expression.
trait Tap: Sized {
    fn tap(self, f: impl FnOnce(&Self)) -> Self {
        f(&self);
        self
    }
}
impl<T> Tap for T {}

// REQ-003 / AC-007: built-in defaults expose the canonicalized home as the only root.
#[cfg(unix)]
#[test]
fn default_config_exposes_canonical_home_as_the_only_allowed_root() {
    let home = std::env::var_os("HOME").expect("HOME is set");
    let expected = std::fs::canonicalize(PathBuf::from(home)).expect("canonical home exists");
    let config = HostConfig::load_default();
    assert_eq!(config.allowed_project_roots, vec![expected.clone()]);
    assert_eq!(config.acp_registry_url, None);
    assert_eq!(config.opencode_server_url, None);
    assert!(config.acp_agents.is_empty());
    assert!(!config.sdk_bridge_enabled);
    assert_eq!(config.sdk_bridge_path, None);
    assert!(!config.sdk_bridge_use_bundled_cli);
    assert_eq!(config.lightweight_generation_timeout_secs, 15);
}

#[cfg(unix)]
#[test]
fn missing_config_file_returns_defaults_including_the_home_root() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let config =
        HostConfig::load_from(&dir.path().join("config.toml")).expect("missing file is ok");
    assert_eq!(config, HostConfig::load_default());
    let home = std::env::var_os("HOME").expect("HOME is set");
    assert_eq!(
        config.allowed_project_roots,
        vec![std::fs::canonicalize(PathBuf::from(home)).expect("canonical home exists")]
    );
}

#[test]
fn one_configured_root_is_loaded_and_canonicalized() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let root = dir.path().join("projects");
    std::fs::create_dir(&root).expect("create root");
    let expected = std::fs::canonicalize(&root).expect("canonicalize root");
    let path = write_config(
        dir.path(),
        &format!("allowed_project_roots = [{}]\n", quoted_path(&root)),
    );
    let config = HostConfig::load_from(&path).expect("valid config");
    assert_eq!(config.allowed_project_roots, vec![expected]);
}

#[test]
fn two_configured_roots_keep_their_configured_order() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let first = dir.path().join("second");
    let second = dir.path().join("first");
    std::fs::create_dir(&first).expect("create first configured root");
    std::fs::create_dir(&second).expect("create second configured root");
    let path = write_config(
        dir.path(),
        &format!(
            "allowed_project_roots = [{}, {}]\n",
            quoted_path(&first),
            quoted_path(&second)
        ),
    );
    let config = HostConfig::load_from(&path).expect("valid config");
    assert_eq!(
        config.allowed_project_roots,
        vec![
            std::fs::canonicalize(&first).expect("canonicalize first"),
            std::fs::canonicalize(&second).expect("canonicalize second"),
        ]
    );
}

#[test]
fn malformed_project_root_lists_fail_closed() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let missing = dir.path().join("missing");
    let file = dir.path().join("not_a_directory");
    std::fs::write(&file, "data").expect("create regular file");
    let mut cases = vec![
        "allowed_project_roots = []".to_string(),
        "allowed_project_roots = [\"relative/roots\"]".to_string(),
        "allowed_project_roots = \"not an array\"".to_string(),
        format!("allowed_project_roots = [{}]", quoted_path(&missing)),
        format!("allowed_project_roots = [{}]", quoted_path(&file)),
    ];
    #[cfg(unix)]
    cases.push("allowed_project_roots = [\"/\"]".to_string());
    for (index, body) in cases.iter().enumerate() {
        let path = write_config(dir.path(), &format!("{body}\n"));
        assert!(
            HostConfig::load_from(&path).is_err(),
            "invalid root case {index} must fail closed"
        );
    }
}

#[test]
fn optional_integrations_and_acp_agents_are_parsed_and_unknown_keys_ignored() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let root = dir.path().join("projects");
    std::fs::create_dir(&root).expect("create root");
    let bridge = dir.path().join("bridge.bin");
    let path = write_config(
        dir.path(),
        &format!(
            r#"
allowed_project_roots = [{}]
acp_registry_url = "https://acp.example/registry"
opencode_server_url = "http://127.0.0.1:4096"
sdk_bridge_enabled = true
sdk_bridge_path = {}
sdk_bridge_use_bundled_cli = true
lightweight_generation_timeout_secs = 42
unknown_future_key = "ignored"

[[acp_agents]]
id = "codex"
command = "codex-acp"
args = ["--stdio", "--verbose"]

[[acp_agents]]
id = "opencode"
command = "opencode"
args = []
"#,
            quoted_path(&root),
            quoted_path(&bridge)
        ),
    );
    let config = HostConfig::load_from(&path).expect("valid config");
    assert_eq!(
        config.acp_registry_url.as_deref(),
        Some("https://acp.example/registry")
    );
    assert_eq!(
        config.opencode_server_url.as_deref(),
        Some("http://127.0.0.1:4096")
    );
    assert_eq!(config.acp_agents.len(), 2);
    let codex: &AcpAgentConfig = &config.acp_agents[0];
    assert_eq!(codex.agent_id, "codex");
    assert_eq!(codex.command, "codex-acp");
    assert_eq!(codex.args, vec!["--stdio", "--verbose"]);
    let opencode_agent = &config.acp_agents[1];
    assert_eq!(opencode_agent.agent_id, "opencode");
    assert_eq!(opencode_agent.command, "opencode");
    assert!(opencode_agent.args.is_empty());
    assert!(config.sdk_bridge_enabled);
    assert_eq!(config.sdk_bridge_path, Some(bridge));
    assert!(config.sdk_bridge_use_bundled_cli);
    assert_eq!(config.lightweight_generation_timeout_secs, 42);
}

#[test]
fn zero_lightweight_generation_timeout_is_rejected() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let path = write_config(dir.path(), "lightweight_generation_timeout_secs = 0\n");
    assert!(HostConfig::load_from(&path).is_err());
}

fn one_root_sandbox() -> (tempfile::TempDir, PathBuf, FsSandbox) {
    let (dir, root) = root_with_entries("root");
    std::fs::write(root.join("alpha.txt"), "alpha").expect("write alpha.txt");
    std::fs::create_dir(root.join("nested")).expect("create nested directory");
    let sandbox = FsSandbox::new(vec![root.clone()]);
    (dir, root, sandbox)
}

fn assert_entry(response: &FsListResponse, name: &str, kind: FsListEntryKind) {
    let entry = response
        .entries
        .iter()
        .find(|entry| entry.name == name)
        .unwrap_or_else(|| panic!("missing entry {name}"));
    assert_eq!(entry.kind, kind, "wrong kind for {name}");
}

// REQ-003 / AC-007: a single root is listed directly, including directory kinds and ordering.
#[test]
fn sandbox_lists_one_canonical_root_with_sorted_entries() {
    let (_dir, root, sandbox) = one_root_sandbox();
    let response = sandbox.list(None).expect("single-root listing");
    assert_eq!(response.current_path, path_str(&root));
    assert_eq!(response.parent_path, None);
    assert_eq!(response.roots, vec![path_str(&root)]);
    let names: Vec<&str> = response
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["alpha.txt", "nested"]);
    assert_entry(&response, "alpha.txt", FsListEntryKind::File);
    assert_entry(&response, "nested", FsListEntryKind::Directory);
}

#[test]
fn sandbox_lists_a_child_directory_inside_the_root() {
    let (_dir, root, sandbox) = one_root_sandbox();
    std::fs::write(root.join("nested").join("deep.txt"), "deep").expect("write deep.txt");
    let nested = std::fs::canonicalize(root.join("nested")).expect("canonicalize nested");
    let response = sandbox
        .list(Some(path_str(&nested)))
        .expect("child listing");
    assert_eq!(response.current_path, path_str(&nested));
    assert_entry(&response, "deep.txt", FsListEntryKind::File);
}

#[test]
fn sandbox_lists_multiple_roots_as_a_virtual_root() {
    let dir = tempfile::tempdir().expect("temporary roots");
    let first = std::fs::canonicalize(dir.path().join("first").tap(|p| {
        std::fs::create_dir(p).expect("create first root");
    }))
    .expect("canonicalize first root");
    let second = std::fs::canonicalize(dir.path().join("second").tap(|p| {
        std::fs::create_dir(p).expect("create second root");
    }))
    .expect("canonicalize second root");
    let sandbox = FsSandbox::new(vec![first.clone(), second.clone()]);
    let response = sandbox.list(None).expect("virtual-root listing");
    assert_eq!(response.current_path, "");
    assert_eq!(response.parent_path, None);
    assert_eq!(response.roots, vec![path_str(&first), path_str(&second)]);
    assert_eq!(response.entries.len(), 2);
    for (entry, root) in response.entries.iter().zip([&first, &second]) {
        assert_eq!(entry.path, path_str(root));
        assert_eq!(entry.kind, FsListEntryKind::Directory);
    }
}

#[test]
fn sandbox_blocks_parent_traversal_and_absolute_paths_outside_roots() {
    let dir = tempfile::tempdir().expect("temporary roots");
    let (_guard, root, sandbox) = one_root_sandbox();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).expect("create outside directory");
    let traversal = format!("{}/nested/../alpha.txt", path_str(&root));
    assert!(
        matches!(
            sandbox.list(Some(&traversal)),
            Err(FsSandboxError::Forbidden)
        ),
        "a .. component must be forbidden even when it stays inside the root"
    );
    assert!(matches!(
        sandbox.list(Some(path_str(&outside))),
        Err(FsSandboxError::Forbidden)
    ));
}

#[cfg(unix)]
#[test]
fn sandbox_blocks_symlinks_that_escape_the_root() {
    let dir = tempfile::tempdir().expect("temporary roots");
    let root = std::fs::canonicalize(dir.path().join("root").tap(|p| {
        std::fs::create_dir(p).expect("create root");
    }))
    .expect("canonicalize root");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).expect("create outside directory");
    std::os::unix::fs::symlink(&outside, root.join("escape")).expect("create escaping symlink");
    let sandbox = FsSandbox::new(vec![root.clone()]);
    assert!(matches!(
        sandbox.list(Some(path_str(&root.join("escape")))),
        Err(FsSandboxError::Forbidden)
    ));
}

#[test]
fn sandbox_reports_not_found_for_missing_children_and_vanished_roots() {
    let (_dir, root, sandbox) = one_root_sandbox();
    let missing_child_path = root.join("gone");
    let missing_child = path_str(&missing_child_path);
    assert!(matches!(
        sandbox.list(Some(missing_child)),
        Err(FsSandboxError::NotFound)
    ));
    std::fs::remove_dir_all(&root).expect("delete configured root at runtime");
    assert!(matches!(sandbox.list(None), Err(FsSandboxError::NotFound)));
}

// `git check-ref-format --branch` refuses a bare `@` and component-level defects such as an empty
// component, a component starting with `.` or one ending with `.lock`; legal nested branches pass.
#[test]
fn project_branch_validator_refuses_invalid_components_and_keeps_nested_branches() {
    for branch in ["@", "a//b", "a/.b", "a.lock/b"] {
        assert!(
            validate_project_branch(branch).is_err(),
            "{branch} must be refused as a default branch"
        );
    }
    for branch in ["main", "feature/x", "a.b/c", "release-1.2"] {
        assert!(
            validate_project_branch(branch).is_ok(),
            "{branch} is a usable Git branch and must be accepted"
        );
    }
}

// Remote host registry and additive schema migration behavior appended below. Existing tests stay intact.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_core::error::CoreError;
use braid_core::host_registry::{HostRegistry, NewRemoteHost, RemoteHostUpdate};
use braid_core::ports::{SecretError, SecretStore};
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::http::{RemoteHostCredentialsResponse, RemoteHostSummary};

#[derive(Default)]
struct MemorySecretStore {
    values: Arc<Mutex<HashMap<String, String>>>,
}

impl MemorySecretStore {
    fn tokens(&self) -> Vec<String> {
        let values = self.values.lock().expect("memory secret store lock");
        let mut tokens: Vec<String> = values.values().cloned().collect();
        tokens.sort();
        tokens
    }

    fn clear(&self) {
        self.values
            .lock()
            .expect("memory secret store lock")
            .clear();
    }
}

#[async_trait]
impl SecretStore for MemorySecretStore {
    async fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self
            .values
            .lock()
            .expect("memory secret store lock")
            .get(key)
            .cloned())
    }

    async fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.values
            .lock()
            .expect("memory secret store lock")
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.values
            .lock()
            .expect("memory secret store lock")
            .remove(key);
        Ok(())
    }
}

fn registry_storage_config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_registry_storage(dir: &Path) -> Storage {
    Storage::open(registry_storage_config(dir))
        .await
        .expect("storage should open")
}

async fn seed_thread_without_title_locked(storage: &Storage, thread_id: &str) {
    storage
        .execute_write(
            "INSERT INTO proj_projects (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ('p-1', 'Demo', '/tmp/braid-migration', 'main', 1, 1)",
        )
        .await
        .expect("seed project");
    storage
        .execute_write(
            "INSERT INTO proj_workspaces (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES ('w-1', 'p-1', 'main', 'active', 'main', '/tmp/braid-migration', 1, 1)",
        )
        .await
        .expect("seed workspace");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads (thread_id, project_id, workspace_id, title, status, provider, model, permission_mode, interaction_mode, updated_at) \
             VALUES ('{thread_id}', 'p-1', 'w-1', 'seed', 'active', 'codex', 'gpt-5', 'supervised', 'normal', 1)"
        ))
        .await
        .expect("seed thread without title_locked");
}

#[tokio::test]
async fn migration_0004_creates_remote_hosts_with_all_registry_columns() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;

    let columns = storage
        .read_string_column("SELECT name FROM pragma_table_info('remote_hosts')")
        .await
        .expect("remote_hosts columns");
    for column in [
        "host_id",
        "display_name",
        "base_url",
        "ws_url",
        "token_id",
        "secret_key",
        "enabled",
        "created_at",
        "updated_at",
    ] {
        assert!(
            columns.iter().any(|name| name == column),
            "remote_hosts must have column {column}"
        );
    }
}

#[tokio::test]
async fn migration_0004_title_locked_is_not_null_zero_for_existing_threads() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    seed_thread_without_title_locked(&storage, "t-1").await;

    let not_null = storage
        .read_string_column(
            "SELECT \"notnull\" FROM pragma_table_info('proj_threads') WHERE name = 'title_locked'",
        )
        .await
        .expect("title_locked notnull metadata");
    assert_eq!(not_null, vec!["1"]);
    let default = storage
        .read_string_column(
            "SELECT dflt_value FROM pragma_table_info('proj_threads') WHERE name = 'title_locked'",
        )
        .await
        .expect("title_locked default metadata");
    assert_eq!(default, vec!["0"]);
    let value = storage
        .read_scalar_i64("SELECT title_locked FROM proj_threads WHERE thread_id = 't-1'")
        .await
        .expect("existing thread title_locked");
    assert_eq!(value, 0);
}

#[tokio::test]
async fn earlier_migrations_keep_their_tables_and_added_thread_columns() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;

    let tables = storage
        .read_string_column("SELECT name FROM sqlite_master WHERE type = 'table'")
        .await
        .expect("table list");
    for table in [
        "command_receipts",
        "events",
        "proj_projects",
        "proj_workspaces",
        "proj_threads",
        "proj_turns",
        "proj_approvals",
        "proj_pull_requests",
        "checkpoints",
        "attachments",
        "auth_tokens",
        "outbox_effects",
        "proj_action_approvals",
        "remote_hosts",
    ] {
        assert!(
            tables.iter().any(|name| name == table),
            "missing table {table}"
        );
    }
    for (table, column) in [
        ("proj_turns", "assistant_message"),
        ("proj_turns", "reasoning_summary"),
        ("proj_turns", "assistant_blob_sha256"),
        ("proj_turns", "tool_calls_json"),
        ("proj_projects", "auto_worktree"),
        ("proj_workspaces", "base_branch"),
        ("proj_turns", "rolled_back_at"),
        ("proj_turns", "rolled_back_by_checkpoint_id"),
        ("checkpoints", "captured_max_turn_ordinal"),
    ] {
        let columns = storage
            .read_string_column(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .await
            .expect("table columns");
        assert!(
            columns.iter().any(|name| name == column),
            "missing {table}.{column}"
        );
    }
}

async fn create_explicit_host(
    registry: &HostRegistry,
    label: &str,
    base_url: &str,
    token: &str,
    token_id: Option<&str>,
) -> RemoteHostSummary {
    registry
        .create(NewRemoteHost {
            display_name: label.to_string(),
            base_url: base_url.to_string(),
            token: token.to_string(),
            token_id: token_id.map(str::to_string),
        })
        .await
        .expect("create host")
}

#[tokio::test]
async fn host_registry_create_keeps_token_only_in_secret_store_and_derives_ws_url() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = HostRegistry::new(storage.clone(), secrets.clone());

    let summary = create_explicit_host(
        &registry,
        "Remote Alpha",
        "http://127.0.0.1:7420",
        "alpha-secret-token",
        Some("token-a"),
    )
    .await;
    assert_eq!(summary.token_id, "token-a");
    assert_eq!(summary.base_url, "http://127.0.0.1:7420");
    assert_eq!(summary.ws_url, "ws://127.0.0.1:7420/ws/rpc");
    assert!(summary.enabled);
    assert!(!summary.host_id.is_empty());
    assert_eq!(secrets.tokens(), vec!["alpha-secret-token"]);

    let rows = storage
        .read_string_column(
            "SELECT host_id || '|' || display_name || '|' || base_url || '|' || ws_url || '|' \
             || token_id || '|' || COALESCE(secret_key, '') || '|' || enabled || '|' \
             || created_at || '|' || updated_at FROM remote_hosts",
        )
        .await
        .expect("remote_hosts row");
    assert_eq!(rows.len(), 1, "create must persist exactly one row");
    assert!(
        !rows[0].contains("alpha-secret-token"),
        "SQLite row must never contain the plaintext token"
    );
    assert_eq!(registry.list().await.expect("list hosts"), vec![summary]);
}

#[tokio::test]
async fn host_registry_update_recomputes_ws_url_and_disable_gates_credentials() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = HostRegistry::new(storage, secrets);

    let summary = create_explicit_host(
        &registry,
        "Remote Beta",
        "https://example.test/braid",
        "beta-secret-token",
        None,
    )
    .await;
    assert!(
        !summary.token_id.is_empty(),
        "generated token id must not be empty"
    );
    assert_eq!(summary.ws_url, "wss://example.test/braid/ws/rpc");

    let updated = registry
        .update(
            &summary.host_id,
            RemoteHostUpdate {
                display_name: Some("Beta Renamed".to_string()),
                base_url: Some("http://127.0.0.1:7500".to_string()),
                enabled: None,
            },
        )
        .await
        .expect("update host");
    assert_eq!(updated.display_name, "Beta Renamed");
    assert_eq!(updated.base_url, "http://127.0.0.1:7500");
    assert_eq!(updated.ws_url, "ws://127.0.0.1:7500/ws/rpc");

    let disabled = registry
        .update(
            &summary.host_id,
            RemoteHostUpdate {
                display_name: None,
                base_url: None,
                enabled: Some(false),
            },
        )
        .await
        .expect("disable host");
    assert!(!disabled.enabled);
    assert!(matches!(
        registry.credentials(&summary.host_id).await,
        Err(CoreError::InvalidState(_))
    ));

    let enabled = registry
        .update(
            &summary.host_id,
            RemoteHostUpdate {
                display_name: None,
                base_url: None,
                enabled: Some(true),
            },
        )
        .await
        .expect("re-enable host");
    assert!(enabled.enabled);
    let credentials: RemoteHostCredentialsResponse = registry
        .credentials(&summary.host_id)
        .await
        .expect("credentials after re-enable");
    assert_eq!(credentials.host_id, summary.host_id);
    assert_eq!(credentials.token, "beta-secret-token");
    assert_eq!(credentials.base_url, "http://127.0.0.1:7500");
    assert_eq!(credentials.ws_url, "ws://127.0.0.1:7500/ws/rpc");
}

#[tokio::test]
async fn host_registry_missing_secret_returns_not_found_without_removing_row() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = HostRegistry::new(storage, secrets.clone());

    let summary = create_explicit_host(
        &registry,
        "Remote Gamma",
        "http://127.0.0.1:7421",
        "gamma-secret-token",
        Some("token-gamma"),
    )
    .await;
    secrets.clear();
    assert!(matches!(
        registry.credentials(&summary.host_id).await,
        Err(CoreError::NotFound)
    ));
    let listed = registry.list().await.expect("list hosts");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].host_id, summary.host_id);
}

#[tokio::test]
async fn host_registry_survives_restart_over_same_storage_and_secrets() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = HostRegistry::new(storage.clone(), secrets.clone());

    let summary = create_explicit_host(
        &registry,
        "Remote Delta",
        "http://127.0.0.1:7422",
        "delta-secret-token",
        Some("token-delta"),
    )
    .await;

    let restarted = HostRegistry::new(storage, secrets);
    assert_eq!(
        restarted.list().await.expect("list hosts after restart"),
        vec![summary.clone()]
    );
    let credentials = restarted
        .credentials(&summary.host_id)
        .await
        .expect("credentials after restart");
    assert_eq!(credentials.token, "delta-secret-token");
    assert_eq!(credentials.base_url, "http://127.0.0.1:7422");
}

#[tokio::test]
async fn host_registry_delete_removes_row_and_secret() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = HostRegistry::new(storage, secrets.clone());

    let summary = create_explicit_host(
        &registry,
        "Remote Epsilon",
        "http://127.0.0.1:7423",
        "epsilon-secret-token",
        Some("token-epsilon"),
    )
    .await;
    registry
        .delete(&summary.host_id)
        .await
        .expect("delete host");

    assert!(
        secrets.tokens().is_empty(),
        "delete must remove the secret store entry"
    );
    assert!(registry.list().await.expect("list hosts").is_empty());
    assert!(matches!(
        registry.credentials(&summary.host_id).await,
        Err(CoreError::NotFound)
    ));
    assert!(matches!(
        registry.delete(&summary.host_id).await,
        Err(CoreError::NotFound)
    ));
}

// A peer address is validated by the registry before a row or a secret is written. Traceability:
// the same strict base_url rules apply to registration and later metadata edits.
#[tokio::test]
async fn host_registry_create_rejects_unsafe_base_urls_without_writing_row_or_secret() {
    let unsafe_urls = [
        "http://user:pass@127.0.0.1:9101",
        "http://127.0.0.1:9101/?next=x",
        "http://127.0.0.1:9101/#fragment",
        "http://",
        "http:///path",
        "http://127.0.0.1:9101/path with-space",
        "http://127.0.0.1:9101/\u{0001}",
        "ftp://127.0.0.1:9101",
        "not-a-url",
    ];
    for base_url in unsafe_urls {
        let dir = tempfile::tempdir().expect("temporary data dir");
        let storage = open_registry_storage(dir.path()).await;
        let secrets = Arc::new(MemorySecretStore::default());
        let registry = HostRegistry::new(storage, secrets.clone());
        let result = registry
            .create(NewRemoteHost {
                display_name: "Unsafe".to_owned(),
                base_url: base_url.to_owned(),
                token: "unsafe-secret-token".to_owned(),
                token_id: None,
            })
            .await;
        assert!(
            result.is_err(),
            "base_url {base_url} must be rejected before any write"
        );
        assert!(
            registry.list().await.expect("list").is_empty(),
            "base_url {base_url} must not create a registry row"
        );
        assert!(
            secrets.tokens().is_empty(),
            "base_url {base_url} must not store a secret"
        );
    }
}

#[tokio::test]
async fn host_registry_update_rejects_unsafe_base_urls_without_mutating_the_row() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    let secrets = Arc::new(MemorySecretStore::default());
    let registry = HostRegistry::new(storage, secrets.clone());
    let peer = create_explicit_host(
        &registry,
        "Safe",
        "http://127.0.0.1:7424",
        "safe-secret-token",
        Some("token-safe"),
    )
    .await;

    for base_url in [
        "http://user:pass@127.0.0.1:9102",
        "http://127.0.0.1:9102?x=1",
        "http://127.0.0.1:9102#fragment",
        "https://",
        "http://127.0.0.1:9102/\t",
        "ws://127.0.0.1:9102",
    ] {
        let before = registry.list().await.expect("list");
        let result = registry
            .update(
                &peer.host_id,
                RemoteHostUpdate {
                    base_url: Some(base_url.to_owned()),
                    ..Default::default()
                },
            )
            .await;
        assert!(result.is_err(), "update must reject base_url {base_url}");
        assert_eq!(
            registry.list().await.expect("list"),
            before,
            "a rejected base_url must leave the row untouched"
        );
        assert_eq!(secrets.tokens(), vec!["safe-secret-token"]);
    }
}

// AC-006 boundary: the diagnostics tail orders retained log bytes oldest first, keeps the newest
// marker intact, stays within 256 KiB and never carries raw credentials.
#[tokio::test]
async fn diagnostics_log_tail_is_chronological_bounded_and_redacted() {
    use braid_core::diagnostics::collect;
    use braid_protocol::host::HostDescriptor;

    const TAIL_LIMIT: usize = 256 * 1024;
    let dir = tempfile::tempdir().expect("temporary data dir");
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs).expect("create logs directory");

    let filler = "routine event entry without credentials\n";
    let older_secret = "OLDER_SECRET_VALUE_0123456789abcdef0123456789abcdef";
    let newer_secret = "NEWER_SECRET_VALUE_fedcba9876543210fedcba9876543210";
    let older = format!(
        "{}{}OLDER_CHRONOLOGY_MARKER\npassword={older_secret}\n",
        filler.repeat(5_200),
        "\n"
    );
    let newer = format!(
        "token={newer_secret}\n{}NEWEST_TAIL_MARKER\n",
        filler.repeat(2_600)
    );
    std::fs::write(logs.join("braid.log.2026-11-28"), &older).expect("write older log");
    std::fs::write(logs.join("braid.log.2026-11-29"), &newer).expect("write newer log");
    assert!(
        older.len() + newer.len() > TAIL_LIMIT,
        "fixture must exceed the diagnostics tail cap"
    );

    let storage = open_registry_storage(dir.path()).await;
    let started_at_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_millis(),
    )
    .unwrap_or_default();
    let bundle = collect(
        dir.path(),
        HostDescriptor::default(),
        &storage,
        started_at_ms,
    )
    .await
    .expect("collect diagnostics");
    let tail = &bundle.log_tail;
    assert!(
        tail.len() <= TAIL_LIMIT,
        "log_tail must stay within 256 KiB, got {} bytes",
        tail.len()
    );
    let older_at = tail.find("OLDER_CHRONOLOGY_MARKER");
    let newer_at = tail.find("NEWEST_TAIL_MARKER");
    assert!(
        older_at.is_some() && newer_at.is_some() && older_at < newer_at,
        "older retained bytes must precede newer bytes (positions {older_at:?} and {newer_at:?})"
    );
    assert!(
        tail.trim_end().ends_with("NEWEST_TAIL_MARKER"),
        "the newest tail marker must remain intact"
    );
    assert!(
        !tail.contains(older_secret) && !tail.contains(newer_secret),
        "log_tail must not leak either raw credential"
    );
}
