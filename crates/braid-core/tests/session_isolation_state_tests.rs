//! Coverage for the U3a session-isolation state: the migration, the read-only accessors on
//! [`Storage`] and the `[isolation]` host-config section.

use std::path::{Path, PathBuf};
use std::time::Duration;

use braid_core::config::{ExplicitPathBehavior, HostConfig, IsolationConfig, IsolationQuickPreset};
use braid_core::error::CoreError;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{
    PathAccessMode, PathGrantScope, PathGrantSource, SessionCapability, SessionIsolationMode,
};
use sqlx::Row;

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(config(dir))
        .await
        .expect("storage should open")
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Seed a project, its main workspace and one thread, honouring the foreign keys.
async fn seed_thread(storage: &Storage, worktree_path: &str) {
    storage
        .execute_write(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ('proj-iso', 'Isolation', '/repos/iso', 'main', 1, 1)",
        )
        .await
        .expect("insert project row");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, \
              updated_at) \
             VALUES ('ws-iso', 'proj-iso', 'main', 'active', 'main', {}, 1, 1)",
            sql_text(worktree_path),
        ))
        .await
        .expect("insert workspace row");
    storage
        .execute_write(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at) \
             VALUES ('thread-iso', 'proj-iso', 'ws-iso', 'Isolation', 'idle', 'codex', 'model-a', \
              'supervised', 'normal', 1)",
        )
        .await
        .expect("insert thread row");
}

/// Insert one path-grant row; `revoked_at` decides whether it stays active.
#[allow(clippy::too_many_arguments)]
async fn insert_grant(
    storage: &Storage,
    grant_id: &str,
    canonical_path: &str,
    access_mode: &str,
    scope: &str,
    source: &str,
    source_turn_id: Option<&str>,
    policy_epoch: i64,
    created_at: i64,
    revoked_at: Option<i64>,
) {
    sqlx::query(
        "INSERT INTO proj_session_path_grants \
         (grant_id, thread_id, workspace_id, canonical_path, is_directory, access_mode, scope, \
          source, source_turn_id, policy_epoch, created_at, updated_at, revoked_at) \
         VALUES (?, 'thread-iso', 'ws-iso', ?, 1, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(grant_id)
    .bind(canonical_path)
    .bind(access_mode)
    .bind(scope)
    .bind(source)
    .bind(source_turn_id)
    .bind(policy_epoch)
    .bind(created_at)
    .bind(created_at)
    .bind(revoked_at)
    .execute(storage.write_pool())
    .await
    .expect("insert grant row");
}

#[tokio::test]
async fn migration_creates_the_isolation_tables_with_expected_columns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = open_storage(dir.path()).await;

    for table in [
        "proj_session_path_grants",
        "proj_session_isolation_state",
        "proj_sandbox_violations",
    ] {
        let row = sqlx::query("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_optional(storage.read_pool())
            .await
            .expect("query sqlite_master");
        assert!(row.is_some(), "migration must create `{table}`");
    }

    let expected: [(&str, &[&str]); 3] = [
        (
            "proj_session_path_grants",
            &[
                "grant_id",
                "thread_id",
                "workspace_id",
                "canonical_path",
                "is_directory",
                "access_mode",
                "scope",
                "source",
                "source_turn_id",
                "policy_epoch",
                "created_at",
                "updated_at",
                "revoked_at",
            ],
        ),
        (
            "proj_session_isolation_state",
            &[
                "thread_id",
                "isolation_mode",
                "ssh_agent_access",
                "capabilities_json",
                "policy_epoch",
                "updated_at",
            ],
        ),
        (
            "proj_sandbox_violations",
            &[
                "violation_id",
                "thread_id",
                "turn_id",
                "canonical_path",
                "operation",
                "rule_hit",
                "created_at",
            ],
        ),
    ];
    for (table, columns) in expected {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!("PRAGMA table_info({table})")))
            .fetch_all(storage.read_pool())
            .await
            .expect("pragma table_info");
        let names: Vec<String> = rows
            .iter()
            .map(|row| row.try_get::<String, _>("name").expect("column name"))
            .collect();
        for column in columns {
            assert!(
                names.iter().any(|name| name == column),
                "`{table}` must define `{column}`; found {names:?}"
            );
        }
    }
}

#[tokio::test]
async fn session_access_scope_reports_defaults_grants_and_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "/repos/iso").await;

    let scope = storage
        .session_access_scope("thread-iso")
        .await
        .expect("scope of a seeded thread");
    assert_eq!(scope.thread_id, "thread-iso");
    assert_eq!(scope.workspace_root.as_deref(), Some("/repos/iso"));
    assert_eq!(scope.isolation_mode, SessionIsolationMode::Strict);
    assert!(!scope.ssh_agent_access);
    assert_eq!(scope.policy_epoch, 0);
    assert!(scope.grants.is_empty(), "no grant row means no grant");

    // An isolation-state row and one grant row are reported as stored.
    sqlx::query(
        "INSERT INTO proj_session_isolation_state \
         (thread_id, isolation_mode, ssh_agent_access, policy_epoch, updated_at) \
         VALUES ('thread-iso', 'unrestricted_override', 1, 7, 5)",
    )
    .execute(storage.write_pool())
    .await
    .expect("insert isolation state");
    insert_grant(
        &storage,
        "grant-b",
        "/tmp/b",
        "read_write",
        "session",
        "approval_card",
        Some("turn-1"),
        7,
        20,
        None,
    )
    .await;
    insert_grant(
        &storage,
        "grant-a",
        "/tmp/a",
        "read_only",
        "once",
        "composer_ref",
        None,
        7,
        10,
        None,
    )
    .await;
    insert_grant(
        &storage,
        "grant-revoked",
        "/tmp/revoked",
        "read_write",
        "session",
        "pre_grant_panel",
        None,
        6,
        30,
        Some(40),
    )
    .await;

    let scope = storage
        .session_access_scope("thread-iso")
        .await
        .expect("scope with grants");
    assert_eq!(
        scope.isolation_mode,
        SessionIsolationMode::UnrestrictedOverride
    );
    assert!(scope.ssh_agent_access);
    assert_eq!(scope.capabilities, vec![SessionCapability::Signing]);
    assert_eq!(scope.policy_epoch, 7);
    let ids: Vec<&str> = scope
        .grants
        .iter()
        .map(|grant| grant.grant_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["grant-a", "grant-b"],
        "active grants are ordered by created_at and exclude the revoked row"
    );
    let first = &scope.grants[0];
    assert_eq!(first.canonical_path, "/tmp/a");
    assert!(first.is_directory);
    assert_eq!(first.access_mode, PathAccessMode::ReadOnly);
    assert_eq!(first.scope, PathGrantScope::Once);
    assert_eq!(first.source, PathGrantSource::ComposerRef);
    assert_eq!(first.source_turn_id, None);
    assert_eq!(first.policy_epoch, 7);
    assert_eq!(first.created_at, 10);
    assert_eq!(first.updated_at, 10);
    let second = &scope.grants[1];
    assert_eq!(second.access_mode, PathAccessMode::ReadWrite);
    assert_eq!(second.scope, PathGrantScope::Session);
    assert_eq!(second.source, PathGrantSource::ApprovalCard);
    assert_eq!(second.source_turn_id.as_deref(), Some("turn-1"));

    let error = storage
        .session_access_scope("thread-missing")
        .await
        .expect_err("a missing thread must not yield a scope");
    assert!(matches!(error, CoreError::NotFound), "got {error:?}");
    assert_eq!(
        storage
            .thread_workspace_root("thread-missing")
            .await
            .expect("missing thread has no root"),
        None
    );
}

#[tokio::test]
async fn session_access_scope_normalizes_legacy_capabilities() {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "/repos/iso").await;
    sqlx::query(
        "INSERT INTO proj_session_isolation_state \
         (thread_id, isolation_mode, ssh_agent_access, capabilities_json, policy_epoch, updated_at) \
         VALUES ('thread-iso', 'strict', 0, ?, 2, 5)",
    )
    .bind(r#"["browser","future_capability","terminal","ssh_agent","dev_caches"]"#)
    .execute(storage.write_pool())
    .await
    .expect("insert legacy capabilities row");

    let scope = storage
        .session_access_scope("thread-iso")
        .await
        .expect("scope with legacy capabilities");
    assert_eq!(
        scope.capabilities,
        vec![
            SessionCapability::Signing,
            SessionCapability::Terminal,
            SessionCapability::Browser,
            SessionCapability::DevTools
        ]
    );
    assert!(scope.ssh_agent_access, "legacy ssh_agent implies signing");

    sqlx::query(
        "UPDATE proj_session_isolation_state \
         SET ssh_agent_access = 1, capabilities_json = '[]' WHERE thread_id = 'thread-iso'",
    )
    .execute(storage.write_pool())
    .await
    .expect("insert legacy ssh flag");
    let scope = storage
        .session_access_scope("thread-iso")
        .await
        .expect("scope with legacy ssh flag");
    assert_eq!(scope.capabilities, vec![SessionCapability::Signing]);
    assert!(scope.ssh_agent_access);
}

#[tokio::test]
async fn session_access_scope_maps_unknown_stored_text_to_unknown() {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "/repos/iso").await;
    insert_grant(
        &storage,
        "grant-future",
        "/tmp/future",
        "append_only",
        "forever",
        "carrier_pigeon",
        None,
        1,
        10,
        None,
    )
    .await;

    let scope = storage
        .session_access_scope("thread-iso")
        .await
        .expect("scope with an unknown grant");
    assert_eq!(scope.grants.len(), 1);
    let grant = &scope.grants[0];
    assert_eq!(grant.access_mode, PathAccessMode::Unknown);
    assert_eq!(grant.scope, PathGrantScope::Unknown);
    assert_eq!(grant.source, PathGrantSource::Unknown);
}

#[tokio::test]
async fn session_sandbox_violations_are_oldest_first_and_bounded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let storage = open_storage(dir.path()).await;
    seed_thread(&storage, "/repos/iso").await;

    for (violation_id, created_at) in [
        ("violation-1", 10),
        ("violation-2", 20),
        ("violation-3", 30),
        ("violation-4", 40),
    ] {
        sqlx::query(
            "INSERT INTO proj_sandbox_violations \
             (violation_id, thread_id, turn_id, canonical_path, operation, rule_hit, created_at) \
             VALUES (?, 'thread-iso', 'turn-1', '/etc/passwd', 'read', 'outside_workspace', ?)",
        )
        .bind(violation_id)
        .bind(created_at)
        .execute(storage.write_pool())
        .await
        .expect("insert violation row");
    }

    let violations = storage
        .session_sandbox_violations("thread-iso", 3)
        .await
        .expect("violations");
    let ids: Vec<&str> = violations
        .iter()
        .map(|violation| violation.violation_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["violation-2", "violation-3", "violation-4"],
        "the newest `limit` rows come back oldest first"
    );
    let newest = &violations[2];
    assert_eq!(newest.thread_id, "thread-iso");
    assert_eq!(newest.turn_id, "turn-1");
    assert_eq!(newest.canonical_path, "/etc/passwd");
    assert_eq!(newest.operation, "read");
    assert_eq!(newest.rule_hit, "outside_workspace");
    assert_eq!(newest.created_at, 40);

    let all = storage
        .session_sandbox_violations("thread-iso", 100)
        .await
        .expect("all violations");
    assert_eq!(all.len(), 4);
    assert_eq!(all[0].violation_id, "violation-1");
    assert!(
        storage
            .session_sandbox_violations("thread-missing", 10)
            .await
            .expect("another thread")
            .is_empty()
    );
}

fn load_config(dir: &Path, contents: &str) -> Result<HostConfig, CoreError> {
    let path: PathBuf = dir.join("config.toml");
    std::fs::write(&path, contents).expect("write config");
    HostConfig::load_from(&path)
}

#[test]
fn isolation_section_parses_every_documented_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = load_config(
        dir.path(),
        "[isolation]\n\
         enabled = false\n\
         fail_closed = true\n\
         access_scope_defaults_locked = true\n\
         explicit_path_behavior = \"always_modal\"\n\
         extra_hard_deny_paths = [\"/tmp/x\"]\n\
         extra_readonly_toolchains = [\"/opt/toolchain\"]\n\
         quick_presets = [{ label = \"Logs\", path = \"/var/log\", extra = 1 }]\n",
    )
    .expect("isolation section should load");
    assert!(!config.isolation.enabled);
    assert!(config.isolation.fail_closed);
    assert!(config.isolation.access_scope_defaults_locked);
    assert_eq!(
        config.isolation.explicit_path_behavior,
        ExplicitPathBehavior::AlwaysModal
    );
    assert_eq!(
        config.isolation.extra_hard_deny_paths,
        vec![PathBuf::from("/tmp/x")]
    );
    assert_eq!(
        config.isolation.extra_readonly_toolchains,
        vec![PathBuf::from("/opt/toolchain")]
    );
    assert_eq!(
        config.isolation.quick_presets,
        vec![IsolationQuickPreset {
            preset_id: "logs".to_owned(),
            label: "Logs".to_owned(),
            path: PathBuf::from("/var/log"),
        }],
        "an absent `id` is derived from the label and unknown keys are ignored"
    );
}

#[test]
fn absent_isolation_section_keeps_the_defaults() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = load_config(dir.path(), "").expect("empty config should load");
    assert_eq!(config.isolation, IsolationConfig::default());
    assert_eq!(
        config.isolation,
        IsolationConfig {
            enabled: true,
            fail_closed: false,
            extra_readonly_toolchains: Vec::new(),
            extra_hard_deny_paths: Vec::new(),
            explicit_path_behavior: ExplicitPathBehavior::ComposerPill,
            quick_presets: Vec::new(),
            access_scope_defaults_locked: false,
        }
    );
}

#[test]
fn isolation_section_rejects_wrong_types_and_unknown_values() {
    for contents in [
        "isolation = 3\n",
        "[isolation]\nenabled = \"yes\"\n",
        "[isolation]\naccess_scope_defaults_locked = \"yes\"\n",
        "[isolation]\nexplicit_path_behavior = \"sometimes\"\n",
        "[isolation]\nextra_hard_deny_paths = [\"relative/path\"]\n",
        "[isolation]\nquick_presets = [\"Logs\"]\n",
        "[isolation]\nquick_presets = [{ path = \"/var/log\" }]\n",
        "[isolation]\nquick_presets = [{ label = \"Logs\" }]\n",
        "[isolation]\nquick_presets = [{ label = \"Logs\", path = \"relative/log\" }]\n",
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let error = load_config(dir.path(), contents)
            .expect_err(&format!("`{contents}` must fail startup"));
        assert!(
            error.to_string().contains("isolation"),
            "the error must name the rejected section: {error}"
        );
    }
}
