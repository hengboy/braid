//! Behavior tests for host configuration validation and the registered optional host integrations.
//!
//! These tests exercise only public interfaces with real temporary files and directories.

use std::path::{Path, PathBuf};

use braid_core::config::{AcpAgentConfig, HostConfig};

/// Quote a path for TOML, escaping backslashes so Windows paths stay literal.
fn quoted_path(path: &Path) -> String {
    format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\"))
}

fn write_config(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(&path, body).expect("write config.toml");
    path
}

// Built-in defaults keep unrelated host configuration neutral.
#[cfg(unix)]
#[test]
fn default_config_keeps_optional_integrations_off() {
    let config = HostConfig::load_default();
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
fn missing_config_file_returns_defaults() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let config =
        HostConfig::load_from(&dir.path().join("config.toml")).expect("missing file is ok");
    assert_eq!(config, HostConfig::load_default());
}

#[test]
fn optional_integrations_and_acp_agents_are_parsed_and_unknown_keys_ignored() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let bridge = dir.path().join("bridge.bin");
    let path = write_config(
        dir.path(),
        &format!(
            r#"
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

#[tokio::test]
async fn migration_0047_round_trips_pending_orchestrator_handoff_brief() {
    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;
    seed_thread_without_title_locked(&storage, "t-brief").await;

    let columns = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_threads')")
        .await
        .expect("proj_threads columns");
    assert!(
        columns
            .iter()
            .any(|name| name == "orchestrator_handoff_brief"),
        "proj_threads must persist the pending orchestrator handoff brief"
    );

    assert_eq!(
        storage
            .get_thread_orchestrator_handoff_brief("t-brief")
            .await
            .expect("read missing brief"),
        None
    );
    storage
        .set_thread_orchestrator_handoff_brief("t-brief", Some("# Conversation Handoff Brief"))
        .await
        .expect("store brief");
    assert_eq!(
        storage
            .get_thread_orchestrator_handoff_brief("t-brief")
            .await
            .expect("read stored brief"),
        Some("# Conversation Handoff Brief".to_owned())
    );
    storage
        .set_thread_orchestrator_handoff_brief("t-brief", None)
        .await
        .expect("clear brief");
    assert_eq!(
        storage
            .get_thread_orchestrator_handoff_brief("t-brief")
            .await
            .expect("read cleared brief"),
        None
    );
}

#[tokio::test]
async fn migration_0048_adds_promotion_columns_updates_default_policy_and_round_trips_anchors() {
    use braid_protocol::domain::ThreadTeamMode;

    let dir = tempfile::tempdir().expect("temporary data dir");
    let storage = open_registry_storage(dir.path()).await;

    let thread_columns = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_threads')")
        .await
        .expect("proj_threads columns");
    for column in [
        "promoted_to_orchestrator_after_turn_id",
        "promoted_discussion_rounds",
    ] {
        assert!(
            thread_columns.iter().any(|name| name == column),
            "proj_threads must have column {column}"
        );
    }
    let worker_columns = storage
        .read_string_column("SELECT name FROM pragma_table_info('proj_agent_team_workers')")
        .await
        .expect("proj_agent_team_workers columns");
    assert!(
        worker_columns
            .iter()
            .any(|name| name == "latest_progress_percent"),
        "proj_agent_team_workers must have column latest_progress_percent"
    );
    assert_eq!(
        storage
            .read_scalar_i64("SELECT auto_merge_if_clean FROM agent_team_policy WHERE id = 1")
            .await
            .expect("fresh default policy auto_merge_if_clean"),
        1,
        "migration 0048 must enable auto_merge_if_clean on the untouched default policy row"
    );

    seed_thread_without_title_locked(&storage, "t-existing").await;
    storage
        .execute_write(
            "INSERT INTO proj_threads (thread_id, project_id, workspace_id, title, status, provider, \
             model, permission_mode, interaction_mode, updated_at, team_mode, \
             promoted_to_orchestrator_after_turn_id, promoted_discussion_rounds) \
             VALUES ('t-anchor', 'p-1', 'w-1', 'anchor', 'idle', 'codex', 'gpt-5', 'supervised', \
             'normal', 1, 'orchestrator', 'turn-3', 3)",
        )
        .await
        .expect("seed anchored thread");
    let anchored = storage
        .get_thread("t-anchor")
        .await
        .expect("anchored thread read")
        .expect("anchored thread exists");
    assert_eq!(anchored.team_mode, ThreadTeamMode::Orchestrator);
    assert_eq!(
        anchored.promoted_to_orchestrator_after_turn_id.as_deref(),
        Some("turn-3")
    );
    assert_eq!(anchored.promoted_discussion_rounds, Some(3));

    // Re-running migration 0048 over an untouched pre-0048 row upgrades it to auto merge.
    storage
        .execute_write(
            "UPDATE agent_team_policy SET auto_merge_if_clean = 0, updated_at = 0 WHERE id = 1",
        )
        .await
        .expect("reset untouched policy row");
    forget_migration_0048(&storage).await;
    drop(storage);
    let upgraded = open_registry_storage(dir.path()).await;
    assert_eq!(
        upgraded
            .read_scalar_i64("SELECT auto_merge_if_clean FROM agent_team_policy WHERE id = 1")
            .await
            .expect("upgraded default policy"),
        1,
        "an untouched pre-0048 policy row must be upgraded to auto_merge_if_clean = 1"
    );
    let re_added = upgraded
        .read_string_column("SELECT name FROM pragma_table_info('proj_threads')")
        .await
        .expect("re-added proj_threads columns");
    assert!(
        re_added
            .iter()
            .any(|name| name == "promoted_to_orchestrator_after_turn_id")
    );

    // A policy row the operator already customized must survive a re-run unchanged.
    upgraded
        .execute_write(
            "UPDATE agent_team_policy SET auto_merge_if_clean = 0, updated_at = 42 WHERE id = 1",
        )
        .await
        .expect("customize policy row");
    forget_migration_0048(&upgraded).await;
    drop(upgraded);
    let customized = open_registry_storage(dir.path()).await;
    assert_eq!(
        customized
            .read_scalar_i64("SELECT auto_merge_if_clean FROM agent_team_policy WHERE id = 1")
            .await
            .expect("customized policy auto_merge_if_clean"),
        0,
        "a customized policy row must not be overwritten by migration 0048"
    );
    assert_eq!(
        customized
            .read_scalar_i64("SELECT updated_at FROM agent_team_policy WHERE id = 1")
            .await
            .expect("customized policy updated_at"),
        42
    );
}

async fn forget_migration_0048(storage: &Storage) {
    for statement in [
        "ALTER TABLE proj_threads DROP COLUMN promoted_to_orchestrator_after_turn_id",
        "ALTER TABLE proj_threads DROP COLUMN promoted_discussion_rounds",
        "ALTER TABLE proj_agent_team_workers DROP COLUMN latest_progress_percent",
    ] {
        storage
            .execute_write(statement)
            .await
            .expect("drop migration 0048 column");
    }
    storage
        .execute_write("DELETE FROM _sqlx_migrations WHERE version = 48")
        .await
        .expect("forget migration 0048 application");
}
