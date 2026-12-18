//! Coverage for the host-level default access scope for new sessions: persistence, revision
//! conflicts, validation, the config lock, host-level events and seeding of new threads/forks.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::config::{HostConfig, IsolationConfig};
use braid_core::isolation::{self, HostAccessScopeDefaultsError};
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::domain::{
    AccessScopeDefaultGrant, HostAccessScopeDefaults, InteractionMode, PathAccessMode,
    PathGrantScope, PathGrantSource, PermissionMode, ServerEvent, SessionAccessScope,
    SessionCapability, SessionIsolationMode,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, ThreadCreateParams,
};
use braid_sandbox::PathDecision;

fn test_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("braid-host-defaults-")
        .tempdir()
        .expect("tempdir")
}

static HOME_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Process `HOME` override guarded by [`HOME_LOCK`], so real-home policy code sees a dedicated
/// home instead of one whose `.braid/session-runtime` contains the test session's `TMPDIR`.
struct HomeOverride {
    previous: Option<std::ffi::OsString>,
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl HomeOverride {
    async fn install(home: &Path) -> Self {
        let guard = HOME_LOCK.lock().await;
        std::fs::create_dir_all(home).expect("fake home");
        let previous = std::env::var_os("HOME");
        // SAFETY: every test in this binary holds `HOME_LOCK` while `HOME` is overridden, so no
        // other test thread reads or writes the variable concurrently.
        unsafe { std::env::set_var("HOME", home) };
        Self {
            previous,
            _guard: guard,
        }
    }
}

impl Drop for HomeOverride {
    fn drop(&mut self) {
        match self.previous.take() {
            // SAFETY: `HOME_LOCK` is still held during this `Drop` body.
            Some(value) => unsafe { std::env::set_var("HOME", value) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}

fn storage_config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(storage_config(dir))
        .await
        .expect("storage should open")
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

async fn submit(handle: &RuntimeHandle, command_id: &str, command: Command) -> CommandResponse {
    handle
        .submit(envelope(command_id, command))
        .await
        .expect("command should answer")
}

async fn get_defaults(handle: &RuntimeHandle, command_id: &str) -> HostAccessScopeDefaults {
    let response = submit(handle, command_id, Command::HostAccessScopeDefaultsGet).await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    serde_json::from_value(response.data).expect("defaults DTO")
}

async fn update_defaults(
    handle: &RuntimeHandle,
    command_id: &str,
    grants: Vec<AccessScopeDefaultGrant>,
    capabilities: Vec<SessionCapability>,
    expected_revision: u64,
) -> CommandResponse {
    submit(
        handle,
        command_id,
        Command::HostAccessScopeDefaultsUpdate {
            grants,
            capabilities,
            expected_revision,
        },
    )
    .await
}

async fn thread_scope(
    handle: &RuntimeHandle,
    command_id: &str,
    thread_id: &str,
) -> SessionAccessScope {
    let response = submit(
        handle,
        command_id,
        Command::ThreadAccessScopeGet {
            thread_id: thread_id.to_owned(),
        },
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    serde_json::from_value(response.data).expect("scope DTO")
}

async fn spawn_runtime(data_dir: &Path, isolation: IsolationConfig) -> (Storage, RuntimeHandle) {
    let storage = open_storage(data_dir).await;
    let provider = Arc::new(MockProvider::new(
        "codex",
        ProviderCapabilities {
            supports_session_fork: true,
            ..Default::default()
        },
    ));
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
    let config = RuntimeConfig {
        data_dir: data_dir.to_path_buf(),
        isolation,
        outbox_poll_interval: Duration::from_millis(20),
        maintenance_interval: Duration::from_millis(50),
        ..RuntimeConfig::default()
    };
    let handle = Runtime::spawn(
        storage.clone(),
        registry,
        BlobStore::new(data_dir.join("blobs")),
        config,
    )
    .await
    .expect("runtime should spawn");
    (storage, handle)
}

async fn create_project(storage: &Storage, root: &Path) -> String {
    std::fs::create_dir_all(root).expect("project root");
    storage
        .create_project("Defaults", &root.to_string_lossy(), "main")
        .await
        .expect("project should be created")
        .project_id
}

async fn create_thread(handle: &RuntimeHandle, command_id: &str, project_id: &str) -> String {
    let response = submit(
        handle,
        command_id,
        Command::ThreadCreate(ThreadCreateParams {
            project_id: project_id.to_owned(),
            title: "Defaults".to_owned(),
            provider: "codex".to_owned(),
            model: "model-a".to_owned(),
            reasoning_effort: None,
            permission_mode: PermissionMode::Supervised,
            interaction_mode: InteractionMode::Normal,
            workspace_mode: None,
            worktree_base_branch: None,
        }),
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned()
}

fn grant(path: &str, is_directory: bool, access_mode: PathAccessMode) -> AccessScopeDefaultGrant {
    AccessScopeDefaultGrant {
        canonical_path: path.to_owned(),
        is_directory,
        access_mode,
    }
}

#[tokio::test]
async fn host_defaults_wire_commands_event_and_grant_source_round_trip() {
    let get: Command = serde_json::from_value(serde_json::json!({
        "method": "host_access_scope_defaults_get"
    }))
    .expect("get method must decode");
    assert_eq!(get, Command::HostAccessScopeDefaultsGet);

    let update: Command = serde_json::from_value(serde_json::json!({
        "method": "host_access_scope_defaults_update",
        "grants": [{
            "canonical_path": "/tmp/example",
            "is_directory": true,
            "access_mode": "read_only"
        }],
        "capabilities": ["ssh_agent", "browser"],
        "expected_revision": 3
    }))
    .expect("update method must decode");
    assert_eq!(
        update,
        Command::HostAccessScopeDefaultsUpdate {
            grants: vec![grant("/tmp/example", true, PathAccessMode::ReadOnly)],
            capabilities: vec![SessionCapability::SshAgent, SessionCapability::Browser],
            expected_revision: 3,
        }
    );

    let event: ServerEvent = serde_json::from_value(serde_json::json!({
        "type": "host_access_scope_defaults_updated",
        "defaults": {
            "grants": [],
            "capabilities": ["browser"],
            "revision": 4,
            "locked": false
        }
    }))
    .expect("host defaults event must decode");
    assert_eq!(
        event,
        ServerEvent::HostAccessScopeDefaultsUpdated {
            defaults: HostAccessScopeDefaults {
                grants: vec![],
                capabilities: vec![SessionCapability::Browser],
                revision: 4,
                locked: false,
            },
        }
    );

    let source: PathGrantSource = serde_json::from_value(serde_json::json!("host_default"))
        .expect("host_default grant source must decode");
    assert_eq!(source, PathGrantSource::HostDefault);
}

#[tokio::test]
async fn defaults_persist_across_reopen_and_tolerate_malformed_rows() {
    let temp = test_tempdir();
    let _home = HomeOverride::install(&temp.path().join("home")).await;
    let data_dir = temp.path().join("data");
    let external = temp.path().join("external");
    let runtime_root = temp.path().join("runtime");
    std::fs::create_dir_all(&external).unwrap();
    let notes = external.join("notes.md");
    std::fs::write(&notes, "notes").unwrap();
    let canonical_notes = std::fs::canonicalize(&notes)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canonical_external = std::fs::canonicalize(&external)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let config = IsolationConfig::default();
    let storage = open_storage(&data_dir).await;

    {
        let mut tx = storage.begin_write().await.unwrap();
        assert_eq!(
            isolation::load_host_access_scope_defaults(&mut tx)
                .await
                .unwrap(),
            HostAccessScopeDefaults::default(),
            "an absent row exposes empty defaults at revision 0"
        );
        let updated = isolation::replace_host_access_scope_defaults(
            &mut tx,
            &config,
            &runtime_root,
            vec![
                grant(&notes.to_string_lossy(), true, PathAccessMode::ReadWrite),
                grant(&external.to_string_lossy(), false, PathAccessMode::ReadOnly),
            ],
            vec![
                SessionCapability::Terminal,
                SessionCapability::SshAgent,
                SessionCapability::Terminal,
            ],
            0,
            100,
        )
        .await
        .expect("valid defaults should persist");
        assert_eq!(updated.revision, 1);
        assert_eq!(
            updated.capabilities,
            vec![SessionCapability::Signing, SessionCapability::Terminal],
            "capabilities are deduplicated in canonical order"
        );
        assert_eq!(
            updated.grants,
            vec![
                grant(&canonical_notes, false, PathAccessMode::ReadWrite),
                grant(&canonical_external, true, PathAccessMode::ReadOnly),
            ],
            "paths are canonicalized, is_directory comes from metadata and modes are preserved"
        );

        let stale = isolation::replace_host_access_scope_defaults(
            &mut tx,
            &config,
            &runtime_root,
            vec![],
            vec![],
            0,
            110,
        )
        .await;
        assert!(
            matches!(
                stale,
                Err(HostAccessScopeDefaultsError::Conflict { current: 1 })
            ),
            "a stale expected revision must report the current revision: {stale:?}"
        );

        let locked_config = IsolationConfig {
            access_scope_defaults_locked: true,
            ..config.clone()
        };
        let locked = isolation::replace_host_access_scope_defaults(
            &mut tx,
            &locked_config,
            &runtime_root,
            vec![],
            vec![],
            1,
            120,
        )
        .await;
        assert!(
            matches!(locked, Err(HostAccessScopeDefaultsError::Locked)),
            "a locked host must refuse updates: {locked:?}"
        );
        tx.commit().await.unwrap();
    }
    drop(storage);

    let reopened = open_storage(&data_dir).await;
    let mut tx = reopened.begin_write().await.unwrap();
    let loaded = isolation::load_host_access_scope_defaults(&mut tx)
        .await
        .expect("reopened defaults should load");
    assert_eq!(loaded.revision, 1);
    assert_eq!(
        loaded.grants,
        vec![
            grant(&canonical_notes, false, PathAccessMode::ReadWrite),
            grant(&canonical_external, true, PathAccessMode::ReadOnly),
        ]
    );
    assert_eq!(
        loaded.capabilities,
        vec![SessionCapability::Signing, SessionCapability::Terminal]
    );
    tx.commit().await.unwrap();

    // Malformed entries and unknown wire values are skipped without losing the valid entries.
    let grants_json = r#"[{"canonical_path":"/tmp/keep","is_directory":true,"access_mode":"read_only"},{"canonical_path":"/tmp/drop","is_directory":true,"access_mode":"append_only"},{"bad":true}]"#;
    let capabilities_json = r#"["browser","future_capability","terminal","ssh_agent"]"#;
    reopened
        .execute_write(&format!(
            "UPDATE host_access_scope_defaults SET grants_json = {}, capabilities_json = {}, \
             revision = 4 WHERE id = 1",
            sql_string(grants_json),
            sql_string(capabilities_json)
        ))
        .await
        .expect("overwrite defaults with partially malformed JSON");
    let mut tx = reopened.begin_write().await.unwrap();
    let partial = isolation::load_host_access_scope_defaults(&mut tx)
        .await
        .expect("partially malformed defaults should load");
    assert_eq!(partial.revision, 4);
    assert_eq!(
        partial.grants,
        vec![grant("/tmp/keep", true, PathAccessMode::ReadOnly)]
    );
    assert_eq!(
        partial.capabilities,
        vec![
            SessionCapability::Signing,
            SessionCapability::Terminal,
            SessionCapability::Browser
        ]
    );
    tx.commit().await.unwrap();

    // Completely malformed JSON degrades to empty grants and capabilities while keeping revision.
    reopened
        .execute_write(&format!(
            "UPDATE host_access_scope_defaults SET grants_json = {}, capabilities_json = {} \
             WHERE id = 1",
            sql_string("not-json"),
            sql_string("{\"nope\":1}")
        ))
        .await
        .expect("overwrite defaults with malformed JSON");
    let mut tx = reopened.begin_write().await.unwrap();
    let malformed = isolation::load_host_access_scope_defaults(&mut tx)
        .await
        .expect("malformed defaults should load");
    assert_eq!(malformed.revision, 4);
    assert!(malformed.grants.is_empty());
    assert!(malformed.capabilities.is_empty());
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn defaults_persist_new_capabilities_and_normalize_legacy_aliases() {
    let temp = test_tempdir();
    let home = temp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let data_dir = temp.path().join("data");
    let runtime_root = temp.path().join("runtime");
    let storage = open_storage(&data_dir).await;
    let config = IsolationConfig::default();

    let mut tx = storage.begin_write().await.unwrap();
    let updated = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![],
        vec![
            SessionCapability::GlobalInstall,
            SessionCapability::Cloud,
            SessionCapability::Automation,
            SessionCapability::Desktop,
            SessionCapability::DevCaches,
            SessionCapability::Git,
            SessionCapability::Browser,
            SessionCapability::Docker,
            SessionCapability::Terminal,
            SessionCapability::SshAgent,
            SessionCapability::Signing,
            SessionCapability::DevTools,
        ],
        0,
        100,
    )
    .await
    .expect("new and legacy capabilities should persist");
    assert_eq!(
        updated.capabilities,
        vec![
            SessionCapability::Signing,
            SessionCapability::Terminal,
            SessionCapability::Docker,
            SessionCapability::Browser,
            SessionCapability::Git,
            SessionCapability::DevTools,
            SessionCapability::Desktop,
            SessionCapability::Automation,
            SessionCapability::Cloud,
            SessionCapability::GlobalInstall,
        ]
    );
    tx.commit().await.unwrap();

    for (raw, expected) in [
        (
            r#"["browser","future_capability","terminal","ssh_agent"]"#,
            vec![
                SessionCapability::Signing,
                SessionCapability::Terminal,
                SessionCapability::Browser,
            ],
        ),
        (
            r#"["dev_caches","desktop","global_install"]"#,
            vec![
                SessionCapability::DevTools,
                SessionCapability::Desktop,
                SessionCapability::GlobalInstall,
            ],
        ),
    ] {
        storage
            .execute_write(&format!(
                "UPDATE host_access_scope_defaults SET capabilities_json = {} WHERE id = 1",
                sql_string(raw)
            ))
            .await
            .expect("write legacy capabilities json");
        let mut tx = storage.begin_write().await.unwrap();
        let loaded = isolation::load_host_access_scope_defaults(&mut tx)
            .await
            .expect("legacy defaults should load");
        assert_eq!(loaded.capabilities, expected, "raw {raw}");
        tx.commit().await.unwrap();
    }
}

#[tokio::test]
async fn defaults_validation_rejects_invalid_inputs_without_bumping_revision() {
    let temp = test_tempdir();
    let _home = HomeOverride::install(&temp.path().join("home")).await;
    let data_dir = temp.path().join("data");
    let home = temp.path().join("home");
    let external = temp.path().join("external");
    let runtime_root = temp.path().join("runtime");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "secret").unwrap();
    std::fs::create_dir_all(&external).unwrap();
    let notes = external.join("notes.md");
    std::fs::write(&notes, "notes").unwrap();
    let notes_text = notes.to_string_lossy().into_owned();
    let external_text = external.to_string_lossy().into_owned();
    let storage = open_storage(&data_dir).await;
    let config = IsolationConfig::default();
    let mut tx = storage.begin_write().await.unwrap();

    let assert_invalid = |result: Result<HostAccessScopeDefaults, HostAccessScopeDefaultsError>,
                          needle: &str| {
        match result {
            Err(HostAccessScopeDefaultsError::Invalid(message)) => {
                assert!(
                    message.contains(needle),
                    "validation message `{message}` should contain `{needle}`"
                );
            }
            other => panic!("expected validation error containing `{needle}`, got {other:?}"),
        }
    };

    // Missing path.
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![grant(
            &temp.path().join("missing.md").to_string_lossy(),
            false,
            PathAccessMode::ReadOnly,
        )],
        vec![],
        0,
        10,
    )
    .await;
    assert_invalid(result, "does not exist");

    // Home-expanded credential path on the hard-deny list.
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![grant("~/.ssh/id_ed25519", false, PathAccessMode::ReadOnly)],
        vec![],
        0,
        20,
    )
    .await;
    assert_invalid(result, "blocked");

    // A system path every session already reads is not a grantable default.
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![grant("/etc", true, PathAccessMode::ReadOnly)],
        vec![],
        0,
        25,
    )
    .await;
    assert_invalid(result, "covered");

    // Configured extra hard-deny path.
    let denied_config = IsolationConfig {
        extra_hard_deny_paths: vec![std::fs::canonicalize(&external).unwrap()],
        ..config.clone()
    };
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &denied_config,
        &runtime_root,
        Some(&home),
        vec![grant(&external_text, true, PathAccessMode::ReadOnly)],
        vec![],
        0,
        30,
    )
    .await;
    assert_invalid(result, "blocked");

    // Duplicate canonical paths in different spellings.
    let duplicate_spelling = external.join(".").join("notes.md");
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![
            grant(&notes_text, false, PathAccessMode::ReadOnly),
            grant(
                &duplicate_spelling.to_string_lossy(),
                false,
                PathAccessMode::ReadWrite,
            ),
        ],
        vec![],
        0,
        40,
    )
    .await;
    assert_invalid(result, "duplicate");

    // Relative path.
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![grant("relative/path", false, PathAccessMode::ReadOnly)],
        vec![],
        0,
        50,
    )
    .await;
    assert_invalid(result, "absolute");

    // Empty path.
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![grant("   ", false, PathAccessMode::ReadOnly)],
        vec![],
        0,
        60,
    )
    .await;
    assert_invalid(result, "empty");

    // Unknown access mode.
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![grant(&notes_text, false, PathAccessMode::Unknown)],
        vec![],
        0,
        70,
    )
    .await;
    assert_invalid(result, "access mode");

    // Unknown capability.
    let result = isolation::replace_host_access_scope_defaults_with_home(
        &mut tx,
        &config,
        &runtime_root,
        Some(&home),
        vec![],
        vec![SessionCapability::Unknown],
        0,
        80,
    )
    .await;
    assert_invalid(result, "capability");

    let defaults = isolation::load_host_access_scope_defaults(&mut tx)
        .await
        .expect("defaults remain readable");
    assert_eq!(
        defaults,
        HostAccessScopeDefaults::default(),
        "no rejected update may bump the revision or persist partial input"
    );
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn config_parses_access_scope_defaults_locked_flag() {
    let dir = test_tempdir();
    let _home = HomeOverride::install(&dir.path().join("home")).await;
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[isolation]\naccess_scope_defaults_locked = true\n").unwrap();
    let loaded = HostConfig::load_from(&path).expect("config should load");
    assert!(loaded.isolation.access_scope_defaults_locked);

    std::fs::write(&path, "").unwrap();
    let default_config = HostConfig::load_from(&path).expect("empty config should load");
    assert!(!default_config.isolation.access_scope_defaults_locked);

    std::fs::write(
        &path,
        "[isolation]\naccess_scope_defaults_locked = \"yes\"\n",
    )
    .unwrap();
    let error = HostConfig::load_from(&path).expect_err("wrong type must be rejected");
    assert!(
        error.to_string().contains("access_scope_defaults_locked"),
        "error must name the rejected key: {error}"
    );
}

#[tokio::test]
async fn actor_updates_defaults_seeds_new_threads_and_forks_without_mutating_existing_sessions() {
    let temp = test_tempdir();
    let _home = HomeOverride::install(&temp.path().join("home")).await;
    let data_dir = temp.path().join("data");
    let repo = temp.path().join("repo");
    let external = temp.path().join("external");
    std::fs::create_dir_all(&external).unwrap();
    let notes = external.join("notes.md");
    let spec = external.join("spec.md");
    std::fs::write(&notes, "notes").unwrap();
    std::fs::write(&spec, "spec").unwrap();
    let canonical_notes = std::fs::canonicalize(&notes)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canonical_spec = std::fs::canonicalize(&spec)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let (storage, handle) = spawn_runtime(&data_dir, IsolationConfig::default()).await;
    let project_id = create_project(&storage, &repo).await;

    let empty = get_defaults(&handle, "defaults-get-empty").await;
    assert_eq!(empty, HostAccessScopeDefaults::default());

    // No defaults: a new thread keeps the pre-feature empty scope with no isolation row.
    let thread_empty = create_thread(&handle, "create-empty", &project_id).await;
    let empty_scope = thread_scope(&handle, "scope-empty", &thread_empty).await;
    assert_eq!(empty_scope.isolation_mode, SessionIsolationMode::Strict);
    assert_eq!(empty_scope.policy_epoch, 0);
    assert!(!empty_scope.ssh_agent_access);
    assert!(empty_scope.capabilities.is_empty());
    assert!(empty_scope.grants.is_empty());

    let mut global = handle
        .bus()
        .open_global_subscription(&storage)
        .await
        .expect("global subscription should open");

    let response = update_defaults(
        &handle,
        "defaults-update-1",
        vec![grant(
            &notes.to_string_lossy(),
            false,
            PathAccessMode::ReadWrite,
        )],
        vec![
            SessionCapability::Terminal,
            SessionCapability::SshAgent,
            SessionCapability::Terminal,
        ],
        0,
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let updated: HostAccessScopeDefaults =
        serde_json::from_value(response.data.clone()).expect("updated DTO");
    assert_eq!(updated.revision, 1);
    assert_eq!(updated.grants.len(), 1);
    assert_eq!(updated.grants[0].canonical_path, canonical_notes);
    assert_eq!(updated.grants[0].access_mode, PathAccessMode::ReadWrite);
    assert_eq!(
        updated.capabilities,
        vec![SessionCapability::Signing, SessionCapability::Terminal]
    );

    let envelope = tokio::time::timeout(Duration::from_secs(2), global.rx.recv())
        .await
        .expect("host event should arrive")
        .expect("broadcast frame");
    assert_eq!(envelope.seq, 0);
    assert_eq!(envelope.stream_id, "host:local");
    assert_eq!(
        envelope.event,
        ServerEvent::HostAccessScopeDefaultsUpdated {
            defaults: updated.clone()
        }
    );
    assert!(global.should_deliver(&envelope));

    let thread_one = create_thread(&handle, "create-one", &project_id).await;
    let scope_one = thread_scope(&handle, "scope-one", &thread_one).await;
    assert_eq!(scope_one.isolation_mode, SessionIsolationMode::Strict);
    assert_eq!(scope_one.policy_epoch, 1);
    assert!(
        scope_one.ssh_agent_access,
        "ssh_agent_access mirrors signing"
    );
    assert_eq!(
        scope_one.capabilities,
        vec![SessionCapability::Signing, SessionCapability::Terminal]
    );
    assert_eq!(scope_one.grants.len(), 1);
    let seeded = &scope_one.grants[0];
    assert_eq!(seeded.canonical_path, canonical_notes);
    assert_eq!(seeded.access_mode, PathAccessMode::ReadWrite);
    assert_eq!(seeded.scope, PathGrantScope::Session);
    assert_eq!(seeded.source, PathGrantSource::HostDefault);
    assert_eq!(seeded.policy_epoch, 1);
    assert!(!seeded.is_directory);

    // A second update changes the defaults for future sessions only.
    let response = update_defaults(
        &handle,
        "defaults-update-2",
        vec![grant(
            &spec.to_string_lossy(),
            false,
            PathAccessMode::ReadOnly,
        )],
        vec![SessionCapability::Browser],
        1,
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let updated_second: HostAccessScopeDefaults =
        serde_json::from_value(response.data).expect("updated DTO");
    assert_eq!(updated_second.revision, 2);
    assert_eq!(
        updated_second.capabilities,
        vec![SessionCapability::Browser]
    );
    let second_event = tokio::time::timeout(Duration::from_secs(2), global.rx.recv())
        .await
        .expect("second host event should arrive")
        .expect("broadcast frame");
    assert_eq!(
        second_event.event,
        ServerEvent::HostAccessScopeDefaultsUpdated {
            defaults: updated_second.clone()
        }
    );

    let scope_one_after = thread_scope(&handle, "scope-one-after", &thread_one).await;
    assert_eq!(
        scope_one_after, scope_one,
        "updating defaults must not mutate an existing session's scope"
    );

    // Stale revision is rejected with a conflict naming the current revision and emits no event.
    let stale = update_defaults(&handle, "defaults-update-stale", vec![], vec![], 0).await;
    assert_eq!(stale.status, CommandStatus::Rejected, "{stale:?}");
    let error = stale.error.as_ref().expect("rejection carries an error");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        error.message.contains("conflict"),
        "message: {}",
        error.message
    );
    assert!(
        error.message.contains(&updated_second.revision.to_string()),
        "message must contain current revision: {}",
        error.message
    );
    assert!(
        global.rx.try_recv().is_err(),
        "a rejected update must not publish a host event"
    );
    let defaults_after_stale = get_defaults(&handle, "defaults-get-after-stale").await;
    assert_eq!(defaults_after_stale.revision, 2);
    assert_eq!(defaults_after_stale.grants, updated_second.grants);

    let thread_two = create_thread(&handle, "create-two", &project_id).await;
    let scope_two = thread_scope(&handle, "scope-two", &thread_two).await;
    assert_eq!(scope_two.isolation_mode, SessionIsolationMode::Strict);
    assert_eq!(scope_two.policy_epoch, 1);
    assert!(!scope_two.ssh_agent_access);
    assert_eq!(scope_two.capabilities, vec![SessionCapability::Browser]);
    assert_eq!(scope_two.grants.len(), 1);
    assert_eq!(scope_two.grants[0].canonical_path, canonical_spec);
    assert_eq!(scope_two.grants[0].access_mode, PathAccessMode::ReadOnly);
    assert_eq!(scope_two.grants[0].source, PathGrantSource::HostDefault);

    // A fork inherits the current defaults too.
    let now = braid_core::now_ms();
    sqlx::query(
        "INSERT INTO proj_turns \
         (turn_id, thread_id, ordinal, status, provider, model, user_message_json, created_at, \
          finished_at) \
         VALUES ('turn-fork-source', ?, 1, 'completed', 'codex', 'model-a', ?, ?, ?)",
    )
    .bind(&thread_two)
    .bind(serde_json::json!({ "text": "hello", "attachments": [] }).to_string())
    .bind(now)
    .bind(now)
    .execute(storage.write_pool())
    .await
    .expect("insert completed source turn");
    let forked = submit(
        &handle,
        "thread-fork",
        Command::ThreadFork {
            thread_id: thread_two.clone(),
        },
    )
    .await;
    assert_eq!(forked.status, CommandStatus::Accepted, "{forked:?}");
    let target_id = forked.data["thread_id"]
        .as_str()
        .expect("fork target id")
        .to_owned();
    let fork_scope = thread_scope(&handle, "scope-fork", &target_id).await;
    assert_eq!(fork_scope.isolation_mode, SessionIsolationMode::Strict);
    assert_eq!(fork_scope.policy_epoch, 1);
    assert_eq!(fork_scope.capabilities, vec![SessionCapability::Browser]);
    assert_eq!(fork_scope.grants.len(), 1);
    assert_eq!(fork_scope.grants[0].canonical_path, canonical_spec);
    assert_eq!(fork_scope.grants[0].access_mode, PathAccessMode::ReadOnly);
    assert_eq!(fork_scope.grants[0].source, PathGrantSource::HostDefault);

    handle.shutdown().await;
}

#[tokio::test]
async fn actor_rejects_locked_and_invalid_defaults_updates() {
    let temp = test_tempdir();
    let _home = HomeOverride::install(&temp.path().join("home")).await;
    let external = temp.path().join("external");
    let denied = temp.path().join("denied");
    std::fs::create_dir_all(&external).unwrap();
    std::fs::create_dir_all(&denied).unwrap();
    let notes = external.join("notes.md");
    let denied_file = denied.join("secret.txt");
    std::fs::write(&notes, "notes").unwrap();
    std::fs::write(&denied_file, "secret").unwrap();

    // Locked host: get reports locked and update is forbidden.
    let locked_dir = temp.path().join("locked-data");
    let (locked_storage, locked_handle) = spawn_runtime(
        &locked_dir,
        IsolationConfig {
            access_scope_defaults_locked: true,
            ..IsolationConfig::default()
        },
    )
    .await;
    let project_id = create_project(&locked_storage, &temp.path().join("locked-repo")).await;
    let _ = project_id;
    let locked = get_defaults(&locked_handle, "locked-get").await;
    assert!(locked.locked);
    assert_eq!(locked.revision, 0);
    let refused = update_defaults(&locked_handle, "locked-update", vec![], vec![], 0).await;
    assert_eq!(refused.status, CommandStatus::Rejected, "{refused:?}");
    assert_eq!(
        refused.error.as_ref().map(|error| error.code.clone()),
        Some(ErrorCode::Forbidden)
    );
    let still_empty = get_defaults(&locked_handle, "locked-get-after").await;
    assert_eq!(still_empty.revision, 0);
    assert!(still_empty.grants.is_empty());
    locked_handle.shutdown().await;

    // Validation failures keep the revision unchanged.
    let data_dir = temp.path().join("data");
    let isolation = IsolationConfig {
        extra_hard_deny_paths: vec![std::fs::canonicalize(&denied).unwrap()],
        ..IsolationConfig::default()
    };
    let (storage, handle) = spawn_runtime(&data_dir, isolation).await;
    let project_id = create_project(&storage, &temp.path().join("repo")).await;
    let _ = project_id;
    let missing = temp
        .path()
        .join("missing.md")
        .to_string_lossy()
        .into_owned();
    let denied_text = denied_file.to_string_lossy().into_owned();
    let notes_text = notes.to_string_lossy().into_owned();
    let invalid_updates = vec![
        (
            "invalid-missing",
            vec![grant(&missing, false, PathAccessMode::ReadOnly)],
            vec![],
        ),
        (
            "invalid-denied",
            vec![grant(&denied_text, false, PathAccessMode::ReadWrite)],
            vec![],
        ),
        (
            "invalid-duplicate",
            vec![
                grant(&notes_text, false, PathAccessMode::ReadOnly),
                grant(&notes_text, false, PathAccessMode::ReadWrite),
            ],
            vec![],
        ),
        (
            "invalid-capability",
            vec![],
            vec![SessionCapability::Unknown],
        ),
        (
            "invalid-access-mode",
            vec![grant(&notes_text, false, PathAccessMode::Unknown)],
            vec![],
        ),
    ];
    for (command_id, grants, capabilities) in invalid_updates {
        let response = update_defaults(&handle, command_id, grants, capabilities, 0).await;
        assert_eq!(
            response.status,
            CommandStatus::Rejected,
            "{command_id}: {response:?}"
        );
        let error = response.error.as_ref().expect("rejection carries an error");
        assert_eq!(
            error.code,
            ErrorCode::ValidationFailed,
            "{command_id}: {error:?}"
        );
        assert!(!error.message.is_empty(), "{command_id}");
    }
    let defaults = get_defaults(&handle, "get-after-invalid").await;
    assert_eq!(defaults.revision, 0);
    assert!(defaults.grants.is_empty());
    assert!(defaults.capabilities.is_empty());
    handle.shutdown().await;
}

#[tokio::test]
async fn new_thread_seeding_skips_missing_and_hard_denied_default_paths_and_mirrors_ssh_agent() {
    let temp = test_tempdir();
    let _home = HomeOverride::install(&temp.path().join("home")).await;
    let data_dir = temp.path().join("data");
    let repo = temp.path().join("repo");
    let valid_dir = temp.path().join("valid");
    let denied_dir = temp.path().join("denied");
    std::fs::create_dir_all(&valid_dir).unwrap();
    std::fs::create_dir_all(&denied_dir).unwrap();
    let valid_file = valid_dir.join("keep.md");
    let denied_file = denied_dir.join("secret.txt");
    std::fs::write(&valid_file, "keep").unwrap();
    std::fs::write(&denied_file, "secret").unwrap();
    let canonical_valid = std::fs::canonicalize(&valid_file)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let missing = temp
        .path()
        .join("missing.md")
        .to_string_lossy()
        .into_owned();
    let isolation = IsolationConfig {
        extra_hard_deny_paths: vec![std::fs::canonicalize(&denied_dir).unwrap()],
        ..IsolationConfig::default()
    };
    let (storage, handle) = spawn_runtime(&data_dir, isolation.clone()).await;
    let project_id = create_project(&storage, &repo).await;

    // Store defaults directly so invalid paths reach the seeding validation.
    let stored_grants = vec![
        grant(
            &valid_file.to_string_lossy(),
            false,
            PathAccessMode::ReadOnly,
        ),
        grant(&missing, false, PathAccessMode::ReadWrite),
        grant(
            &denied_file.to_string_lossy(),
            false,
            PathAccessMode::ReadWrite,
        ),
    ];
    sqlx::query(
        "INSERT INTO host_access_scope_defaults \
         (id, grants_json, capabilities_json, revision, updated_at) \
         VALUES (1, ?, ?, 1, ?)",
    )
    .bind(serde_json::to_string(&stored_grants).unwrap())
    .bind(
        serde_json::to_string(&vec![
            SessionCapability::SshAgent,
            SessionCapability::Browser,
        ])
        .unwrap(),
    )
    .bind(braid_core::now_ms())
    .execute(storage.write_pool())
    .await
    .expect("insert stored defaults");

    let thread_id = create_thread(&handle, "create-skipping", &project_id).await;
    let scope = thread_scope(&handle, "scope-skipping", &thread_id).await;
    assert_eq!(scope.isolation_mode, SessionIsolationMode::Strict);
    assert_eq!(scope.policy_epoch, 1);
    assert!(scope.ssh_agent_access);
    assert_eq!(
        scope.capabilities,
        vec![SessionCapability::Signing, SessionCapability::Browser]
    );
    assert_eq!(
        scope.grants.len(),
        1,
        "missing and hard-denied default paths are skipped: {:?}",
        scope.grants
    );
    let seeded = &scope.grants[0];
    assert_eq!(seeded.canonical_path, canonical_valid);
    assert_eq!(seeded.access_mode, PathAccessMode::ReadOnly);
    assert_eq!(seeded.source, PathGrantSource::HostDefault);
    assert_eq!(seeded.scope, PathGrantScope::Session);
    assert_eq!(seeded.policy_epoch, 1);
    assert!(!seeded.is_directory);

    handle.shutdown().await;
}

async fn store_defaults_directly(
    storage: &Storage,
    grants: &[AccessScopeDefaultGrant],
    revision: i64,
) {
    sqlx::query(
        "INSERT INTO host_access_scope_defaults \
         (id, grants_json, capabilities_json, revision, updated_at) \
         VALUES (1, ?, '[]', ?, ?) \
         ON CONFLICT(id) DO UPDATE SET \
         grants_json = excluded.grants_json, capabilities_json = excluded.capabilities_json, \
         revision = excluded.revision, updated_at = excluded.updated_at",
    )
    .bind(serde_json::to_string(grants).unwrap())
    .bind(revision)
    .bind(braid_core::now_ms())
    .execute(storage.write_pool())
    .await
    .expect("store defaults directly");
}

#[tokio::test]
async fn new_thread_seeding_is_order_independent_for_nested_defaults() {
    let temp = test_tempdir();
    let home = temp.path().join("home");
    let _home = HomeOverride::install(&home).await;
    let data_dir = temp.path().join("data");
    let repo = temp.path().join("repo");
    let runtime_root = temp.path().join("runtime");
    let external = temp.path().join("external");
    let nested = external.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    let top_file = external.join("top.txt");
    let child_file = nested.join("child.md");
    let secret_file = nested.join("secret.txt");
    std::fs::write(&top_file, "top").unwrap();
    std::fs::write(&child_file, "child").unwrap();
    std::fs::write(&secret_file, "secret").unwrap();
    let canonical_parent = std::fs::canonicalize(&external)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canonical_nested = std::fs::canonicalize(&nested)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canonical_child = std::fs::canonicalize(&child_file)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canonical_top = std::fs::canonicalize(&top_file).unwrap();
    let canonical_secret = std::fs::canonicalize(&secret_file).unwrap();
    let parent_grant_rw = grant(&external.to_string_lossy(), true, PathAccessMode::ReadWrite);
    let parent_grant_ro = grant(&external.to_string_lossy(), true, PathAccessMode::ReadOnly);
    let nested_grant_rw = grant(&nested.to_string_lossy(), true, PathAccessMode::ReadWrite);
    let nested_grant_ro = grant(&nested.to_string_lossy(), true, PathAccessMode::ReadOnly);
    let child_grant = grant(
        &child_file.to_string_lossy(),
        false,
        PathAccessMode::ReadOnly,
    );
    let (storage, handle) = spawn_runtime(&data_dir, IsolationConfig::default()).await;
    let project_id = create_project(&storage, &repo).await;
    let config = IsolationConfig::default();

    // `parent-first` / `child-first` invert the same grants; `parent-rw` / `parent-ro` invert
    // which level is writable. The effective decision must always follow the most specific grant.
    let orders = [
        (
            "parent-rw-parent-first",
            vec![
                parent_grant_rw.clone(),
                nested_grant_ro.clone(),
                child_grant.clone(),
            ],
            PathAccessMode::ReadWrite,
            PathAccessMode::ReadOnly,
        ),
        (
            "parent-rw-child-first",
            vec![
                child_grant.clone(),
                nested_grant_ro.clone(),
                parent_grant_rw.clone(),
            ],
            PathAccessMode::ReadWrite,
            PathAccessMode::ReadOnly,
        ),
        (
            "parent-ro-parent-first",
            vec![
                parent_grant_ro.clone(),
                nested_grant_rw.clone(),
                child_grant.clone(),
            ],
            PathAccessMode::ReadOnly,
            PathAccessMode::ReadWrite,
        ),
        (
            "parent-ro-child-first",
            vec![
                child_grant.clone(),
                nested_grant_rw.clone(),
                parent_grant_ro.clone(),
            ],
            PathAccessMode::ReadOnly,
            PathAccessMode::ReadWrite,
        ),
    ];
    for (index, (label, stored_grants, top_mode, nested_mode)) in orders.into_iter().enumerate() {
        store_defaults_directly(&storage, &stored_grants, index as i64 + 1).await;
        let thread_id = create_thread(&handle, &format!("create-{label}"), &project_id).await;
        let scope = thread_scope(&handle, &format!("scope-{label}"), &thread_id).await;
        let mut seeded: Vec<(String, PathAccessMode, bool)> = scope
            .grants
            .iter()
            .map(|grant| {
                (
                    grant.canonical_path.clone(),
                    grant.access_mode,
                    grant.is_directory,
                )
            })
            .collect();
        seeded.sort_by(|a, b| a.0.cmp(&b.0));
        let mut expected = vec![
            (canonical_parent.clone(), top_mode, true),
            (canonical_nested.clone(), nested_mode, true),
            (canonical_child.clone(), PathAccessMode::ReadOnly, false),
        ];
        expected.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            seeded, expected,
            "{label}: every nested default must be seeded with its own mode"
        );

        let policy = isolation::build_session_policy_with_home(
            &config,
            &thread_id,
            &repo,
            &runtime_root,
            "codex",
            &scope,
            &home,
        );
        let expected_top = match top_mode {
            PathAccessMode::ReadWrite => PathDecision::AllowReadWrite {
                canonical: canonical_top.clone(),
            },
            _ => PathDecision::AllowRead {
                canonical: canonical_top.clone(),
            },
        };
        let expected_secret = match nested_mode {
            PathAccessMode::ReadWrite => PathDecision::AllowReadWrite {
                canonical: canonical_secret.clone(),
            },
            _ => PathDecision::AllowRead {
                canonical: canonical_secret.clone(),
            },
        };
        assert_eq!(
            policy.decide(&canonical_top),
            expected_top,
            "{label}: parent-level file must follow the parent grant"
        );
        assert_eq!(
            policy.decide(&canonical_secret),
            expected_secret,
            "{label}: nested file must follow the most specific grant regardless of input order"
        );
    }

    handle.shutdown().await;
}

#[tokio::test]
async fn new_thread_seeding_skips_workspace_defaults_and_keeps_external_ones() {
    let temp = test_tempdir();
    let _home = HomeOverride::install(&temp.path().join("home")).await;
    let data_dir = temp.path().join("data");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let canonical_repo = std::fs::canonicalize(&repo).unwrap();
    let inside_file = canonical_repo.join("inside.md");
    std::fs::write(&inside_file, "inside").unwrap();
    let external = temp.path().join("external");
    std::fs::create_dir_all(&external).unwrap();
    let outside_file = external.join("outside.md");
    std::fs::write(&outside_file, "outside").unwrap();
    let canonical_inside = std::fs::canonicalize(&inside_file)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let canonical_outside = std::fs::canonicalize(&outside_file)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let (storage, handle) = spawn_runtime(&data_dir, IsolationConfig::default()).await;
    let project_id = create_project(&storage, &canonical_repo).await;
    store_defaults_directly(
        &storage,
        &[
            grant(
                &inside_file.to_string_lossy(),
                false,
                PathAccessMode::ReadWrite,
            ),
            grant(
                &outside_file.to_string_lossy(),
                false,
                PathAccessMode::ReadWrite,
            ),
        ],
        1,
    )
    .await;

    let thread_id = create_thread(&handle, "create-workspace-skip", &project_id).await;
    let scope = thread_scope(&handle, "scope-workspace-skip", &thread_id).await;
    assert_eq!(
        scope.grants.len(),
        1,
        "workspace-inside defaults are skipped and external defaults are seeded: {:?}",
        scope.grants
    );
    let seeded = &scope.grants[0];
    assert_eq!(seeded.canonical_path, canonical_outside);
    assert_ne!(seeded.canonical_path, canonical_inside);
    assert_eq!(seeded.access_mode, PathAccessMode::ReadWrite);

    handle.shutdown().await;
}
