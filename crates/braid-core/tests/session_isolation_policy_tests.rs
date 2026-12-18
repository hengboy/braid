//! Isolation policy compilation, preflight decisions, grant lifecycle and attachment projection.

use std::path::Path;
use std::time::Duration;

use braid_core::config::{IsolationConfig, IsolationQuickPreset};
use braid_core::error::CoreError;
use braid_core::isolation::{
    self, NewPathGrant, build_session_policy_with_home, effective_preflight_provider,
    normalize_capabilities, preflight_for_provider_with_home, preflight_host_with_home,
    preflight_with_home, project_attachments, quick_presets,
};
use braid_core::ports::ResolvedAttachment;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::domain::{
    ConfirmedPathGrantInput, PathAccessMode, PathGrantScope, PathGrantSource, SessionAccessScope,
    SessionCapability, SessionIsolationMode,
};

fn storage_config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn seeded_storage(data_dir: &Path, workspace: &Path) -> Storage {
    let storage = Storage::open(storage_config(data_dir))
        .await
        .expect("storage should open");
    storage
        .execute_write(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ('proj-p', 'Policy', '/repos/p', 'main', 1, 1)",
        )
        .await
        .expect("insert project");
    let workspace_text = workspace.to_string_lossy().replace('\'', "''");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, \
              updated_at) \
             VALUES ('ws-p', 'proj-p', 'main', 'active', 'main', '{workspace_text}', 1, 1)"
        ))
        .await
        .expect("insert workspace");
    storage
        .execute_write(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, updated_at) \
             VALUES ('thread-p', 'proj-p', 'ws-p', 'Policy', 'idle', 'codex', 'model-a', \
              'supervised', 'normal', 1)",
        )
        .await
        .expect("insert thread");
    storage
}

fn empty_scope(workspace_root: &Path) -> SessionAccessScope {
    SessionAccessScope {
        thread_id: "thread-p".to_owned(),
        workspace_root: Some(workspace_root.to_string_lossy().into_owned()),
        isolation_mode: SessionIsolationMode::Strict,
        ssh_agent_access: false,
        capabilities: Vec::new(),
        policy_epoch: 0,
        grants: Vec::new(),
    }
}

#[test]
fn preflight_classifies_already_covered_grantable_and_blocked() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("worktree");
    let external = temp.path().join("external");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::create_dir_all(home.join("Library")).unwrap();
    std::fs::write(workspace.join("lib.rs"), "fn main() {}").unwrap();
    std::fs::write(external.join("spec.md"), "spec").unwrap();
    std::fs::write(home.join(".ssh").join("id_ed25519"), "secret").unwrap();

    let config = IsolationConfig::default();
    let mut scope = empty_scope(&workspace);
    let external_file = external.join("spec.md");
    let grantable = preflight_with_home(
        &external_file.to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(grantable.rule, "grantable");
    assert!(grantable.allowed);
    assert_eq!(
        grantable.canonical_path.as_deref(),
        Some(
            std::fs::canonicalize(&external_file)
                .unwrap()
                .to_string_lossy()
                .as_ref()
        )
    );
    assert_eq!(grantable.reason, None);

    scope.grants.push(braid_protocol::domain::SessionPathGrant {
        grant_id: "g1".to_owned(),
        canonical_path: std::fs::canonicalize(&external)
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        is_directory: true,
        access_mode: PathAccessMode::ReadOnly,
        scope: PathGrantScope::Session,
        source: PathGrantSource::PreGrantPanel,
        source_turn_id: None,
        policy_epoch: 1,
        created_at: 1,
        updated_at: 1,
    });
    let granted = preflight_with_home(
        &external_file.to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(granted.rule, "already_covered");
    assert!(granted.allowed);
    assert_eq!(granted.reason, None);

    let workspace_file = preflight_with_home(
        &workspace.join("lib.rs").to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(workspace_file.rule, "already_covered");
    assert!(workspace_file.allowed);

    let hard_denied = preflight_with_home(
        &home.join(".ssh").join("id_ed25519").to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(hard_denied.rule, "blocked");
    assert!(!hard_denied.allowed);
    assert!(hard_denied.reason.is_some());

    let missing = preflight_with_home(
        &temp.path().join("does-not-exist").to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(missing.rule, "blocked");
    assert!(!missing.allowed);
    assert!(
        missing
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("exist"))
    );

    let home_root = preflight_with_home(
        &home.to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(home_root.rule, "blocked");
    assert!(!home_root.allowed);

    let enclosing_protected = preflight_with_home(
        &home.join("Library").to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(enclosing_protected.rule, "blocked");
    assert!(!enclosing_protected.allowed);
}

#[test]
fn preflight_distinguishes_dangling_symlink_from_nonexistent_path() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("worktree");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh").join("id_ed25519"), "secret").unwrap();

    let config = IsolationConfig::default();
    let scope = empty_scope(&workspace);

    #[cfg(unix)]
    {
        let dangling = workspace.join("dangling");
        std::os::unix::fs::symlink(home.join(".ssh/new_key"), &dangling).unwrap();
        let result = preflight_with_home(
            &dangling.to_string_lossy(),
            &workspace,
            &scope,
            &config,
            &runtime,
            Some(&home),
        );
        assert_eq!(result.rule, "blocked");
        assert!(!result.allowed);
        assert_eq!(result.canonical_path, None);
        assert_eq!(result.reason.as_deref(), Some("path cannot be resolved"));
    }

    let missing = temp.path().join("missing/new.txt");
    assert!(!missing.exists());
    let expected_canonical = std::fs::canonicalize(temp.path())
        .unwrap()
        .join("missing/new.txt");
    let result = preflight_with_home(
        &missing.to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(result.rule, "blocked");
    assert!(!result.allowed);
    assert_eq!(
        result.canonical_path.as_deref(),
        Some(expected_canonical.to_string_lossy().as_ref())
    );
    assert_eq!(result.reason.as_deref(), Some("path does not exist"));

    let host_missing =
        preflight_host_with_home(&missing.to_string_lossy(), &config, &runtime, &home);
    assert_eq!(host_missing.rule, "blocked");
    assert!(!host_missing.allowed);
    assert_eq!(
        host_missing.canonical_path.as_deref(),
        Some(expected_canonical.to_string_lossy().as_ref())
    );
    assert_eq!(host_missing.reason.as_deref(), Some("path does not exist"));
}

#[cfg(unix)]
#[test]
fn preflight_preserves_escaping_canonical_for_missing_leaf_under_symlinked_directory() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("worktree");
    let external = temp.path().join("external");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&external).unwrap();

    let config = IsolationConfig::default();
    let scope = empty_scope(&workspace);

    std::os::unix::fs::symlink(&external, workspace.join("link")).unwrap();
    let escaped = workspace.join("link/new.txt");
    assert!(!escaped.exists());
    let result = preflight_with_home(
        &escaped.to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    let expected = std::fs::canonicalize(&external).unwrap().join("new.txt");
    assert_eq!(result.rule, "blocked");
    assert!(!result.allowed);
    assert_eq!(result.reason.as_deref(), Some("path does not exist"));
    assert_eq!(
        result.canonical_path.as_deref(),
        Some(expected.to_string_lossy().as_ref())
    );
    assert!(!expected.starts_with(std::fs::canonicalize(&workspace).unwrap()));

    let inside = workspace.join("src/new.txt");
    let covered = preflight_with_home(
        &inside.to_string_lossy(),
        &workspace,
        &scope,
        &config,
        &runtime,
        Some(&home),
    );
    assert_eq!(covered.rule, "already_covered");
    assert!(covered.allowed);
}

#[test]
fn host_preflight_without_thread_classifies_grantable_and_blocked() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let external = temp.path().join("external");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&external).unwrap();
    std::fs::create_dir_all(home.join(".braid")).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::create_dir_all(home.join("Library")).unwrap();
    std::fs::write(external.join("spec.md"), "spec").unwrap();
    std::fs::write(home.join(".braid").join("braid.db"), "db").unwrap();
    std::fs::write(home.join(".ssh").join("id_ed25519"), "secret").unwrap();

    let config = IsolationConfig::default();
    let external_file = external.join("spec.md");
    let grantable =
        preflight_host_with_home(&external_file.to_string_lossy(), &config, &runtime, &home);
    assert_eq!(grantable.rule, "grantable");
    assert!(grantable.allowed);
    assert!(grantable.canonical_path.is_some());
    assert!(!grantable.is_directory);
    assert_eq!(grantable.reason, None);

    let grantable_dir =
        preflight_host_with_home(&external.to_string_lossy(), &config, &runtime, &home);
    assert_eq!(grantable_dir.rule, "grantable");
    assert!(grantable_dir.allowed);
    assert!(grantable_dir.is_directory);

    for blocked_path in [
        "/Users".to_owned(),
        home.join(".braid")
            .join("braid.db")
            .to_string_lossy()
            .into_owned(),
        home.join(".ssh")
            .join("id_ed25519")
            .to_string_lossy()
            .into_owned(),
        home.join("Library").to_string_lossy().into_owned(),
        home.to_string_lossy().into_owned(),
    ] {
        let blocked = preflight_host_with_home(&blocked_path, &config, &runtime, &home);
        assert_eq!(blocked.rule, "blocked", "path {blocked_path}");
        assert!(!blocked.allowed, "path {blocked_path}");
        assert!(blocked.reason.is_some(), "path {blocked_path}");
    }

    let missing = preflight_host_with_home(
        &temp.path().join("does-not-exist").to_string_lossy(),
        &config,
        &runtime,
        &home,
    );
    assert_eq!(missing.rule, "blocked");
    assert!(!missing.allowed);
    assert!(
        missing
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("exist"))
    );

    let relative = preflight_host_with_home("relative/path", &config, &runtime, &home);
    assert_eq!(relative.rule, "blocked");
    assert!(!relative.allowed);
    assert!(
        relative
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("absolute"))
    );
}

#[test]
fn preflight_for_provider_uses_own_runtime_profile_and_denies_other_providers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("worktree");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    let codex_file = home.join(".codex").join("config.toml");
    std::fs::write(&codex_file, "model = \"x\"").unwrap();

    let config = IsolationConfig::default();
    let scope = empty_scope(&workspace);
    let path = codex_file.to_string_lossy();

    let own = preflight_for_provider_with_home(
        &path,
        &workspace,
        &scope,
        &config,
        &runtime,
        "codex",
        Some(&home),
    );
    assert_eq!(own.rule, "already_covered");
    assert!(own.allowed);
    assert_eq!(own.reason, None);

    let other = preflight_for_provider_with_home(
        &path,
        &workspace,
        &scope,
        &config,
        &runtime,
        "claude",
        Some(&home),
    );
    assert_eq!(other.rule, "blocked");
    assert!(!other.allowed);
    assert!(
        other
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("another provider's configuration"))
    );

    let unknown = preflight_with_home(&path, &workspace, &scope, &config, &runtime, Some(&home));
    assert_eq!(unknown.rule, "blocked");
    assert!(!unknown.allowed);
    assert!(
        unknown
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("another provider's configuration"))
    );
}

#[test]
fn shared_agents_skills_directory_is_not_another_providers_configuration() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("worktree");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(home.join(".agents/skills/bro")).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    let config = IsolationConfig::default();
    let scope = empty_scope(&workspace);
    let skills = home.join(".agents/skills");
    let path = skills.to_string_lossy();

    for provider in ["claude", "gemini", "codex", "opencode"] {
        let result = preflight_for_provider_with_home(
            &path,
            &workspace,
            &scope,
            &config,
            &runtime,
            provider,
            Some(&home),
        );
        if matches!(provider, "codex" | "opencode") {
            assert_eq!(result.rule, "already_covered", "{provider}");
        } else {
            assert_eq!(result.rule, "grantable", "{provider}: {:?}", result.reason);
            assert!(result.allowed, "{provider}");
        }
    }

    let host = preflight_host_with_home(&path, &config, &runtime, &home);
    assert_eq!(host.rule, "grantable", "{:?}", host.reason);
    assert!(host.allowed);
}

#[cfg(unix)]
#[test]
fn symlinked_claude_skills_alias_is_not_another_providers_configuration() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("worktree");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(home.join(".agents/skills/bro")).unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(home.join(".agents/skills"), home.join(".claude/skills")).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    let config = IsolationConfig::default();
    let scope = empty_scope(&workspace);
    let skills = home.join(".agents/skills");
    let path = skills.to_string_lossy();

    for provider in ["claude", "gemini", "codex", "opencode"] {
        let result = preflight_for_provider_with_home(
            &path,
            &workspace,
            &scope,
            &config,
            &runtime,
            provider,
            Some(&home),
        );
        if matches!(provider, "codex" | "opencode") {
            assert_eq!(result.rule, "already_covered", "{provider}");
        } else {
            assert_eq!(result.rule, "grantable", "{provider}: {:?}", result.reason);
            assert!(result.allowed, "{provider}");
        }
    }

    let host = preflight_host_with_home(&path, &config, &runtime, &home);
    assert_eq!(host.rule, "grantable", "{:?}", host.reason);
    assert!(host.allowed);
}

#[test]
fn effective_preflight_provider_prefers_requested_and_falls_back() {
    assert_eq!(
        effective_preflight_provider("codex", Some("claude")),
        "claude"
    );
    assert_eq!(
        effective_preflight_provider("codex", Some("  claude  ")),
        "claude"
    );
    assert_eq!(effective_preflight_provider("codex", None), "codex");
    assert_eq!(effective_preflight_provider("codex", Some("")), "codex");
    assert_eq!(effective_preflight_provider("codex", Some("   ")), "codex");
}

#[test]
fn effective_preflight_provider_classifies_switched_provider_home_config() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("worktree");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    let codex_config = home.join(".codex").join("config.toml");
    let claude_settings = home.join(".claude").join("settings.json");
    std::fs::write(&codex_config, "model = \"x\"").unwrap();
    std::fs::write(&claude_settings, "{}").unwrap();

    let config = IsolationConfig::default();
    let scope = empty_scope(&workspace);
    let codex_config = codex_config.to_string_lossy();
    let claude_settings = claude_settings.to_string_lossy();

    // Persisted provider is codex, but the composer switched to claude.
    let switched = effective_preflight_provider("codex", Some("claude"));
    assert_eq!(switched, "claude");
    let own = preflight_for_provider_with_home(
        &claude_settings,
        &workspace,
        &scope,
        &config,
        &runtime,
        switched,
        Some(&home),
    );
    assert_eq!(own.rule, "already_covered");
    assert!(own.allowed);
    let other = preflight_for_provider_with_home(
        &codex_config,
        &workspace,
        &scope,
        &config,
        &runtime,
        switched,
        Some(&home),
    );
    assert_eq!(other.rule, "blocked");
    assert!(!other.allowed);
    assert!(
        other
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("another provider's configuration"))
    );

    // Without a requested provider the persisted codex profile still applies.
    let fallback = effective_preflight_provider("codex", None);
    assert_eq!(fallback, "codex");
    let own_codex = preflight_for_provider_with_home(
        &codex_config,
        &workspace,
        &scope,
        &config,
        &runtime,
        fallback,
        Some(&home),
    );
    assert_eq!(own_codex.rule, "already_covered");
    assert!(own_codex.allowed);
    let other_claude = preflight_for_provider_with_home(
        &claude_settings,
        &workspace,
        &scope,
        &config,
        &runtime,
        fallback,
        Some(&home),
    );
    assert_eq!(other_claude.rule, "blocked");
    assert!(!other_claude.allowed);
    assert!(
        other_claude
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("another provider's configuration"))
    );
}

#[tokio::test]
async fn confirmed_grants_skip_denied_and_missing_and_bump_epoch_once() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace = temp.path().join("workspace");
    let external = temp.path().join("external");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    let external_file = external.join("notes.md");
    std::fs::write(&external_file, "notes").unwrap();
    let storage = seeded_storage(&data_dir, &workspace).await;

    let config = IsolationConfig::default();
    let input = vec![
        ConfirmedPathGrantInput {
            path: temp
                .path()
                .join("missing.md")
                .to_string_lossy()
                .into_owned(),
            access_mode: PathAccessMode::ReadWrite,
            scope: PathGrantScope::Once,
        },
        ConfirmedPathGrantInput {
            path: "/".to_owned(),
            access_mode: PathAccessMode::ReadWrite,
            scope: PathGrantScope::Session,
        },
        ConfirmedPathGrantInput {
            path: external_file.to_string_lossy().into_owned(),
            access_mode: PathAccessMode::ReadWrite,
            scope: PathGrantScope::Session,
        },
        ConfirmedPathGrantInput {
            path: external_file.to_string_lossy().into_owned(),
            access_mode: PathAccessMode::ReadOnly,
            scope: PathGrantScope::Session,
        },
    ];
    let mut tx = storage.begin_write().await.unwrap();
    let applied = isolation::apply_confirmed_grants(
        &mut tx, "thread-p", "ws-p", &workspace, &config, &runtime, &input, 100,
    )
    .await
    .expect("apply grants");
    tx.commit().await.unwrap();
    assert_eq!(applied.applied, 1, "only the existing safe file is granted");
    assert_eq!(applied.scope.policy_epoch, 1);
    assert_eq!(applied.scope.grants.len(), 1);
    let grant = &applied.scope.grants[0];
    assert_eq!(grant.access_mode, PathAccessMode::ReadOnly);
    assert_eq!(grant.scope, PathGrantScope::Session);
    assert_eq!(grant.source, PathGrantSource::ComposerRef);
    assert!(!grant.is_directory);
}

#[tokio::test]
async fn grant_lifecycle_updates_mode_and_revokes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace = temp.path().join("workspace");
    let external = temp.path().join("external");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    let storage = seeded_storage(&data_dir, &workspace).await;
    let config = IsolationConfig::default();

    let mut tx = storage.begin_write().await.unwrap();
    let scope = isolation::insert_path_grant(
        &mut tx,
        "thread-p",
        "ws-p",
        &workspace,
        &config,
        &runtime,
        NewPathGrant {
            path: external.to_string_lossy().into_owned(),
            is_directory: true,
            access_mode: PathAccessMode::ReadOnly,
            scope: PathGrantScope::Session,
            source: PathGrantSource::PreGrantPanel,
            source_turn_id: None,
        },
        10,
    )
    .await
    .expect("insert grant");
    tx.commit().await.unwrap();
    assert_eq!(scope.policy_epoch, 1);
    assert_eq!(scope.grants.len(), 1);
    let grant_id = scope.grants[0].grant_id.clone();
    assert!(scope.grants[0].is_directory);

    let mut tx = storage.begin_write().await.unwrap();
    let scope = isolation::update_grant_mode(
        &mut tx,
        "thread-p",
        &grant_id,
        PathAccessMode::ReadWrite,
        20,
    )
    .await
    .expect("update mode");
    tx.commit().await.unwrap();
    assert_eq!(scope.policy_epoch, 2);
    assert_eq!(scope.grants[0].access_mode, PathAccessMode::ReadWrite);

    let mut tx = storage.begin_write().await.unwrap();
    let scope = isolation::revoke_grant(&mut tx, "thread-p", &grant_id, 30)
        .await
        .expect("revoke");
    tx.commit().await.unwrap();
    assert_eq!(scope.policy_epoch, 3);
    assert!(scope.grants.is_empty());

    let mut tx = storage.begin_write().await.unwrap();
    let missing = isolation::revoke_grant(&mut tx, "thread-p", &grant_id, 40).await;
    assert!(matches!(missing, Err(CoreError::NotFound)));
}

#[tokio::test]
async fn isolation_state_persists_ordered_capabilities_and_legacy_ssh() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let storage = seeded_storage(&data_dir, &workspace).await;

    let mut tx = storage.begin_write().await.unwrap();
    let scope = isolation::set_isolation_state(
        &mut tx,
        "thread-p",
        None,
        None,
        Some(vec![
            SessionCapability::Browser,
            SessionCapability::Docker,
            SessionCapability::Unknown,
            SessionCapability::Docker,
        ]),
        10,
    )
    .await
    .expect("set capabilities");
    tx.commit().await.unwrap();
    assert_eq!(
        scope.capabilities,
        vec![SessionCapability::Docker, SessionCapability::Browser]
    );
    assert!(!scope.ssh_agent_access);
    assert_eq!(scope.policy_epoch, 1);

    let mut tx = storage.begin_write().await.unwrap();
    let scope = isolation::set_isolation_state(&mut tx, "thread-p", None, Some(true), None, 20)
        .await
        .expect("enable legacy SSH access");
    tx.commit().await.unwrap();
    assert_eq!(
        scope.capabilities,
        vec![
            SessionCapability::Signing,
            SessionCapability::Docker,
            SessionCapability::Browser
        ]
    );
    assert!(scope.ssh_agent_access);
    assert_eq!(scope.policy_epoch, 2);
}

#[test]
fn normalize_capabilities_migrates_legacy_aliases_and_keeps_canonical_order() {
    assert_eq!(
        normalize_capabilities(vec![
            SessionCapability::DevCaches,
            SessionCapability::Terminal,
            SessionCapability::SshAgent,
            SessionCapability::Unknown,
            SessionCapability::SshAgent,
            SessionCapability::Desktop,
            SessionCapability::DevTools,
        ]),
        vec![
            SessionCapability::Signing,
            SessionCapability::Terminal,
            SessionCapability::DevTools,
            SessionCapability::Desktop,
        ]
    );
}

#[tokio::test]
async fn isolation_state_normalizes_legacy_capabilities_and_persists_new_ones() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let storage = seeded_storage(&data_dir, &workspace).await;

    sqlx::query(
        "INSERT INTO proj_session_isolation_state \
         (thread_id, isolation_mode, ssh_agent_access, capabilities_json, policy_epoch, updated_at) \
         VALUES ('thread-p', 'strict', 0, ?, 3, 5)",
    )
    .bind(r#"["browser","future_capability","terminal","ssh_agent","dev_caches"]"#)
    .execute(storage.write_pool())
    .await
    .expect("insert legacy isolation state row");

    let mut tx = storage.begin_write().await.unwrap();
    let scope = isolation::load_access_scope(&mut tx, "thread-p")
        .await
        .expect("load legacy scope");
    assert_eq!(
        scope.capabilities,
        vec![
            SessionCapability::Signing,
            SessionCapability::Terminal,
            SessionCapability::Browser,
            SessionCapability::DevTools
        ]
    );
    assert!(scope.ssh_agent_access);

    // A normalized equivalent of a legacy row is not a change: no epoch bump.
    let same = isolation::set_isolation_state(
        &mut tx,
        "thread-p",
        None,
        None,
        Some(vec![
            SessionCapability::Browser,
            SessionCapability::Signing,
            SessionCapability::Terminal,
            SessionCapability::DevTools,
        ]),
        10,
    )
    .await
    .expect("set normalized equivalent");
    assert_eq!(same.policy_epoch, 3);

    let scope = isolation::set_isolation_state(
        &mut tx,
        "thread-p",
        None,
        None,
        Some(vec![
            SessionCapability::GlobalInstall,
            SessionCapability::Cloud,
            SessionCapability::Automation,
            SessionCapability::Desktop,
            SessionCapability::DevTools,
            SessionCapability::Git,
            SessionCapability::Browser,
            SessionCapability::Docker,
            SessionCapability::Terminal,
            SessionCapability::Signing,
            SessionCapability::SshAgent,
            SessionCapability::DevCaches,
            SessionCapability::Unknown,
        ]),
        20,
    )
    .await
    .expect("persist new capabilities");
    assert_eq!(
        scope.capabilities,
        isolation::ALL_SESSION_CAPABILITIES.to_vec()
    );
    assert!(scope.ssh_agent_access);
    assert_eq!(scope.policy_epoch, 4);

    let stored_json: String = sqlx::query_scalar(
        "SELECT capabilities_json FROM proj_session_isolation_state WHERE thread_id = 'thread-p'",
    )
    .fetch_one(&mut *tx)
    .await
    .expect("stored capabilities json");
    assert_eq!(
        stored_json,
        r#"["signing","terminal","docker","browser","git","dev_tools","desktop","automation","cloud","global_install"]"#
    );

    let scope = isolation::set_isolation_state(&mut tx, "thread-p", None, Some(false), None, 30)
        .await
        .expect("disable legacy SSH access");
    assert!(!scope.ssh_agent_access);
    assert!(!scope.capabilities.contains(&SessionCapability::Signing));
    assert_eq!(scope.capabilities.len(), 9);
    tx.commit().await.unwrap();
}

#[test]
fn session_policy_isolates_other_sessions_and_private_keys() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("workspace");
    let other = home.join(".braid/worktrees/repo/braid-thread-other");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/id_ed25519"), "secret").unwrap();
    std::fs::write(other.join("secret.txt"), "secret").unwrap();
    std::fs::write(workspace.join("main.rs"), "fn main() {}").unwrap();

    let config = IsolationConfig::default();
    let scope = empty_scope(&workspace);
    let policy = build_session_policy_with_home(
        &config,
        "thread-p",
        &workspace,
        &temp.path().join("runtime"),
        "codex",
        &scope,
        &home,
    );
    assert!(matches!(
        policy.decide(&workspace.join("main.rs")),
        braid_sandbox::PathDecision::AllowReadWrite { .. }
    ));
    assert!(matches!(
        policy.decide(&other.join("secret.txt")),
        braid_sandbox::PathDecision::Deny {
            reason: braid_sandbox::DenyReason::HardDeny(_),
            ..
        }
    ));
    assert!(matches!(
        policy.decide(&home.join(".ssh/id_ed25519")),
        braid_sandbox::PathDecision::Deny {
            reason: braid_sandbox::DenyReason::HardDeny(_),
            ..
        }
    ));
}

#[test]
fn attachment_projection_rewrites_paths_under_session_runtime() {
    let temp = tempfile::tempdir().expect("tempdir");
    let blobs = temp.path().join("blobs");
    let runtime = temp.path().join("runtime/thread-p");
    std::fs::create_dir_all(&blobs).unwrap();
    let blob = blobs.join("abc123");
    std::fs::write(&blob, "payload").unwrap();
    let mut attachments = vec![ResolvedAttachment {
        attachment_id: "att-1".to_owned(),
        filename: "../weird name.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        size_bytes: 7,
        sha256: "abc123".to_owned(),
        path: blob.clone(),
    }];
    project_attachments(&mut attachments, &runtime).expect("project attachments");
    let target = &attachments[0].path;
    assert!(target.starts_with(runtime.join("attachments")));
    assert_eq!(std::fs::read_to_string(target).unwrap(), "payload");
    assert_ne!(target, &blob);
    assert!(!target.to_string_lossy().contains("weird name"));
    // Idempotent on a second projection, and a write through the projection never reaches the
    // shared content-addressed blob.
    project_attachments(&mut attachments, &runtime).expect("project again");
    std::fs::write(&attachments[0].path, "mutated by provider").unwrap();
    assert_eq!(std::fs::read_to_string(&blob).unwrap(), "payload");
}

#[tokio::test]
async fn one_time_grants_are_rejected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    let workspace = temp.path().join("workspace");
    let external = temp.path().join("external");
    let runtime = temp.path().join("runtime");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    let storage = seeded_storage(&data_dir, &workspace).await;
    let config = IsolationConfig::default();
    let mut tx = storage.begin_write().await.unwrap();
    let result = isolation::insert_path_grant(
        &mut tx,
        "thread-p",
        "ws-p",
        &workspace,
        &config,
        &runtime,
        NewPathGrant {
            path: external.to_string_lossy().into_owned(),
            is_directory: true,
            access_mode: PathAccessMode::ReadOnly,
            scope: PathGrantScope::Once,
            source: PathGrantSource::PreGrantPanel,
            source_turn_id: None,
        },
        10,
    )
    .await;
    assert!(matches!(result, Err(CoreError::InvalidInput(_))));
}

#[test]
fn quick_presets_only_include_existing_home_dirs_and_config_entries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::create_dir_all(home.join("Downloads")).unwrap();
    let custom = temp.path().join("logs");
    std::fs::create_dir_all(&custom).unwrap();
    let config = IsolationConfig {
        quick_presets: vec![IsolationQuickPreset {
            preset_id: "logs".to_owned(),
            label: "Logs".to_owned(),
            path: custom.clone(),
        }],
        ..IsolationConfig::default()
    };
    let presets = quick_presets(&config, Some(&home));
    let by_id = |id: &str| presets.iter().find(|p| p.preset_id == id).unwrap();
    assert!(by_id("documents").exists);
    assert!(by_id("downloads").exists);
    assert!(!by_id("desktop").exists);
    assert!(by_id("logs").exists);
    assert!(presets.iter().all(|p| p.path != home.to_string_lossy()));
}
