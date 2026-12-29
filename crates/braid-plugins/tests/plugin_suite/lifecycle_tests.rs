use crate::common;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use braid_plugins::store::{
    load_lockfile, lockfile_path, plugin_data_dir, plugin_store_dir, provenance_path,
    read_current_pointer, read_provenance, version_dir,
};
use braid_plugins::{PluginError, PluginService, PluginServiceConfig, hash_plugin_tree};
use braid_protocol::plugin::{
    PluginCapability, PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind,
    PluginPanelActionRequest, PluginPanelRenderRequest, PluginStatus,
};
use common::*;
use serde_json::json;

fn local_request(path: &Path) -> PluginInstallRequest {
    PluginInstallRequest {
        source: PluginInstallSource {
            kind: PluginInstallSourceKind::LocalPath,
            location: path.to_string_lossy().to_string(),
        },
        approve_access_growth: true,
        expected_catalog_commit: None,
    }
}

#[tokio::test]
async fn full_hot_plug_lifecycle_with_settings_update_rollback_and_uninstall() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("demo-source");
    write_declarative_plugin(&source, "demo", "1.0.0");

    let service = test_service(&data_dir).await;
    let events: Arc<Mutex<Vec<(u64, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let events_clone = events.clone();
    service.set_change_listener(move |revision, reason| {
        events_clone
            .lock()
            .unwrap()
            .push((revision, reason.to_owned()));
    });

    // Invalid packages are blocked before any store mutation.
    let invalid_dir = temp.path().join("invalid");
    let mut invalid_manifest = declarative_manifest("invalid", "1.0.0");
    invalid_manifest["execution"] = json!("data");
    invalid_manifest["main"] = json!("bin/x.mjs");
    write_plugin(
        &invalid_dir,
        &invalid_manifest,
        &[("bin/x.mjs", "// noop\n")],
    );
    let error = service
        .install(local_request(&invalid_dir))
        .await
        .expect_err("invalid package must be rejected");
    assert_eq!(error.category(), "validation");
    assert!(!data_dir.join("plugins").join("acme.invalid").exists());
    assert!(
        service
            .list_audit(50)
            .entries
            .iter()
            .any(|entry| { entry.action == "install" && entry.outcome == "blocked" })
    );

    // Install hot-activates a declarative plugin and writes the documented layout.
    let installed = service
        .install(local_request(&source))
        .await
        .expect("install must succeed");
    let key = "acme.demo";
    assert!(installed.revision >= 1);
    let plugin = installed.plugin.expect("plugin summary");
    assert_eq!(plugin.qualified_key, key);
    assert_eq!(plugin.version, "1.0.0");
    assert_eq!(plugin.status, PluginStatus::Active);
    assert!(plugin.installed && plugin.enabled);
    assert!(service.is_plugin_active(key));
    assert!(
        events
            .lock()
            .unwrap()
            .iter()
            .any(|(_, reason)| reason == "install")
    );

    let (lockfile, existed) = load_lockfile(&data_dir).unwrap();
    assert!(existed);
    let locked = lockfile.plugins.get(key).expect("lock entry");
    assert_eq!(locked.version, "1.0.0");
    assert!(locked.installed && locked.enabled && !locked.uninstalled && !locked.dismissed);
    let first_hash = locked.content_hash.clone();
    let store_dir = plugin_store_dir(&data_dir, key);
    assert_eq!(
        read_current_pointer(&data_dir, key).as_deref(),
        Some(first_hash.as_str())
    );
    assert!(version_dir(&data_dir, key, &first_hash).is_dir());
    assert!(provenance_path(&data_dir, key, &first_hash).is_file());
    let provenance = read_provenance(&data_dir, key, &first_hash).unwrap();
    assert_eq!(provenance.version, "1.0.0");
    assert_eq!(provenance.qualified_key, key);
    assert_eq!(provenance.manifest.id, "demo");

    let listed = service.list_plugins().await.unwrap();
    assert_eq!(listed.plugins.len(), 1);
    assert_eq!(listed.plugins[0].status, PluginStatus::Active);
    assert!(service.list_audit(20).entries.iter().any(|entry| {
        entry.plugin_key == key && entry.action == "install" && entry.outcome == "ok"
    }));

    // Hot disable / enable without restart.
    let disabled = service.disable(key).await.unwrap();
    assert_eq!(disabled.plugin.unwrap().status, PluginStatus::Disabled);
    assert!(!service.is_plugin_active(key));
    assert!(!load_lockfile(&data_dir).unwrap().0.plugins[key].enabled);
    let enabled = service.enable(key).await.unwrap();
    assert_eq!(enabled.plugin.unwrap().status, PluginStatus::Active);
    assert!(service.is_plugin_active(key));

    // Declarative settings read/write validation.
    let settings = service.get_settings(key).await.unwrap();
    assert_eq!(settings.values["prefix"], json!("hi"));
    assert_eq!(settings.values["max_items"], json!(5));
    let updated = service
        .update_settings(key, json!({ "prefix": "yo" }))
        .await
        .unwrap();
    assert_eq!(updated.values["prefix"], json!("yo"));
    let settings_json = plugin_data_dir(&data_dir, key).join("settings.json");
    assert!(settings_json.is_file());
    let unknown_key = service
        .update_settings(key, json!({ "unknown": true }))
        .await
        .unwrap_err();
    assert_eq!(unknown_key.category(), "validation");
    let wrong_type = service
        .update_settings(key, json!({ "max_items": "many" }))
        .await
        .unwrap_err();
    assert_eq!(wrong_type.category(), "validation");

    // Content update without privilege growth succeeds without approval.
    write_declarative_plugin(&source, "demo", "1.1.0");
    let updated_plugin = service.update(key, false, None).await.unwrap();
    let summary = updated_plugin.plugin.unwrap();
    assert_eq!(summary.version, "1.1.0");
    assert_eq!(summary.previous_version.as_deref(), Some("1.0.0"));
    assert_eq!(summary.status, PluginStatus::Active);
    let second_hash = summary.content_hash.clone().unwrap();
    assert_ne!(first_hash, second_hash);
    assert_eq!(
        read_current_pointer(&data_dir, key).as_deref(),
        Some(second_hash.as_str())
    );
    assert!(version_dir(&data_dir, key, &first_hash).is_dir());
    assert!(version_dir(&data_dir, key, &second_hash).is_dir());
    assert!(service.is_plugin_active(key));

    // Access growth is blocked until explicitly approved.
    let mut growth_manifest = declarative_manifest("demo", "1.2.0");
    growth_manifest["capabilities"] = json!(["settings:own", "notifications:show"]);
    write_plugin(&source, &growth_manifest, &[("README.md", "# Growth\n")]);
    let growth_hash = hash_plugin_tree(&source).unwrap();
    let blocked = service.update(key, false, None).await.unwrap_err();
    assert_eq!(blocked.category(), "access_growth");
    assert!(blocked.to_string().contains("notifications:show"));
    assert_eq!(
        service.list_plugins().await.unwrap().plugins[0].version,
        "1.1.0"
    );
    assert_eq!(
        read_current_pointer(&data_dir, key).as_deref(),
        Some(second_hash.as_str())
    );
    assert!(!version_dir(&data_dir, key, &growth_hash).exists());
    assert!(service.list_audit(50).entries.iter().any(|entry| {
        entry.plugin_key == key
            && entry.action == "update"
            && entry.outcome == "blocked"
            && entry.detail.contains("access_growth")
    }));

    let approved = service
        .update(key, true, None)
        .await
        .unwrap()
        .plugin
        .unwrap();
    assert_eq!(approved.version, "1.2.0");
    assert!(
        approved
            .capabilities
            .contains(&PluginCapability::NotificationsShow)
    );
    assert_eq!(approved.previous_version.as_deref(), Some("1.1.0"));
    assert_eq!(approved.status, PluginStatus::Active);
    assert_eq!(
        read_current_pointer(&data_dir, key).as_deref(),
        Some(growth_hash.as_str())
    );

    // One-click hot rollback restores the retained previous version and its provenance.
    let rolled = service.rollback(key).await.unwrap().plugin.unwrap();
    assert_eq!(rolled.version, "1.1.0");
    assert_eq!(rolled.status, PluginStatus::Active);
    assert_eq!(
        read_current_pointer(&data_dir, key).as_deref(),
        Some(second_hash.as_str())
    );
    assert_eq!(rolled.previous_version.as_deref(), Some("1.2.0"));
    assert!(version_dir(&data_dir, key, &growth_hash).is_dir());
    assert!(service.is_plugin_active(key));
    assert_eq!(
        service.get_settings(key).await.unwrap().values["prefix"],
        json!("yo")
    );

    // Uninstall preserves isolated data unless purge_data is requested.
    fs::write(
        plugin_data_dir(&data_dir, key).join("storage.json"),
        "{\"note\":\"keep\"}\n",
    )
    .unwrap();
    service.uninstall(key, false).await.unwrap();
    assert!(!store_dir.exists());
    assert!(
        plugin_data_dir(&data_dir, key)
            .join("storage.json")
            .is_file()
    );
    assert!(settings_json.is_file());
    assert!(!service.is_plugin_active(key));
    let (lockfile, _) = load_lockfile(&data_dir).unwrap();
    let dismissed = &lockfile.plugins[key];
    assert!(dismissed.uninstalled && dismissed.dismissed && !dismissed.installed);
    assert!(!dismissed.enabled);
    assert!(service.list_audit(50).entries.iter().any(|entry| {
        entry.plugin_key == key && entry.action == "uninstall" && entry.outcome == "ok"
    }));

    // A fresh service instance does not resurrect a removed plugin.
    let restarted = test_service(&data_dir).await;
    assert!(restarted.list_plugins().await.unwrap().plugins.is_empty());
    assert!(!restarted.is_plugin_active(key));

    // Reinstall reuses preserved data and clears dismissal; purge removes data.
    let reinstalled = restarted.install(local_request(&source)).await.unwrap();
    assert_eq!(reinstalled.plugin.unwrap().status, PluginStatus::Active);
    assert_eq!(
        restarted.get_settings(key).await.unwrap().values["prefix"],
        json!("yo")
    );
    restarted.uninstall(key, true).await.unwrap();
    assert!(!plugin_data_dir(&data_dir, key).exists());
    let reasons: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .map(|(_, reason)| reason.clone())
        .collect();
    assert!(reasons.contains(&"disable".to_string()));
    assert!(reasons.contains(&"update".to_string()));
    assert!(reasons.contains(&"rollback".to_string()));
    assert!(reasons.contains(&"uninstall".to_string()));
}

#[tokio::test]
async fn rollback_rejects_tampered_previous_tree() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("source");
    write_declarative_plugin(&source, "tamper", "1.0.0");
    let service = test_service(&data_dir).await;
    let key = "acme.tamper";
    service.install(local_request(&source)).await.unwrap();
    let first_hash = service.list_plugins().await.unwrap().plugins[0]
        .content_hash
        .clone()
        .unwrap();

    write_declarative_plugin(&source, "tamper", "1.1.0");
    service.update(key, false, None).await.unwrap();
    fs::write(
        version_dir(&data_dir, key, &first_hash).join("README.md"),
        "tampered",
    )
    .unwrap();
    let error = service.rollback(key).await.unwrap_err();
    assert_eq!(error.category(), "invalid_state");
    assert!(error.to_string().contains("hash mismatch"), "{error}");
    assert_eq!(
        service.list_plugins().await.unwrap().plugins[0].version,
        "1.1.0"
    );
}

#[tokio::test]
async fn archive_and_catalog_install_with_sandboxed_panel() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let mut manifest = base_manifest(
        "workspace-notes",
        "braid",
        "Workspace Notes",
        "1.0.0",
        "sandboxed-ui",
    );
    manifest["capabilities"] = json!(["settings:own", "storage:own"]);
    manifest["contributes"]["panels"] = json!([{
        "id": "notes-board",
        "title": "Workspace Notes",
        "ui": "components",
        "entry": "ui/panel.json"
    }]);
    manifest["contributes"]["settings"] = json!([{
        "key": "note_title",
        "title": "Default note title",
        "description": "Heading shown at the top of the workspace notes panel.",
        "type": "string",
        "default": "Workspace Notes"
    }]);
    manifest["contributes"]["settingsSections"] = json!([{
        "id": "workspace-notes",
        "title": "Workspace Notes",
        "mode": "hybrid",
        "panelId": "notes-board",
        "settingKeys": ["note_title"]
    }]);
    let panel = json!({
        "kind": "stack",
        "id": "workspace-notes-root",
        "label": "Workspace Notes",
        "children": [{
            "kind": "callout",
            "id": "workspace-notes-intro",
            "tone": "info",
            "text": "Sandboxed notes",
            "children": []
        }]
    });
    repo.write_plugin(
        "plugins/workspace-notes",
        &manifest,
        &[
            ("README.md", "# Workspace Notes\n"),
            (
                "ui/panel.json",
                &serde_json::to_string_pretty(&panel).unwrap(),
            ),
        ],
    );
    repo.commit("add workspace notes plugin");
    let release = repo.release_entry(
        "plugins/workspace-notes",
        "sandboxed-ui",
        &["settings:own", "storage:own"],
        Some("Initial notes release"),
    );
    let entry = repo.catalog_entry(
        "braid.workspace-notes",
        "Workspace Notes",
        "Sandboxed workspace notes plugin",
        &["notes", "ui"],
        true,
        "plugins/workspace-notes",
        vec![release],
    );
    repo.write_catalog(vec![entry]);
    let catalog_commit = repo.head();

    let service = repo.service(&data_dir).await;
    let listed = service.list_plugins().await.unwrap();
    assert_eq!(listed.plugins.len(), 1);
    assert_eq!(listed.catalog_sources, vec![repo.url.clone()]);
    let status = listed.catalog_status.as_ref().expect("catalog status");
    assert!(status.cached);
    assert_eq!(status.commit.as_deref(), Some(catalog_commit.as_str()));
    assert_eq!(status.error, None);
    assert!(
        listed
            .plugins
            .iter()
            .all(|plugin| plugin.status == PluginStatus::Available)
    );
    assert!(
        listed
            .plugins
            .iter()
            .all(|plugin| plugin.official && !plugin.installed)
    );

    let installed = service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "braid.workspace-notes".into(),
            },
            approve_access_growth: true,
            expected_catalog_commit: Some(catalog_commit.clone()),
        })
        .await
        .unwrap();
    let key = "braid.workspace-notes";
    let summary = installed.plugin.unwrap();
    assert_eq!(summary.qualified_key, key);
    assert_eq!(summary.status, PluginStatus::Active);
    assert!(summary.official);
    assert_eq!(
        summary.source.unwrap().kind,
        PluginInstallSourceKind::Catalog
    );
    assert_eq!(
        summary.catalog_commit.as_deref(),
        Some(catalog_commit.as_str())
    );
    assert_eq!(
        summary.catalog_source_url.as_deref(),
        Some(repo.url.as_str())
    );

    let rendered = service
        .render_panel(
            key,
            "notes-board",
            PluginPanelRenderRequest {
                thread_id: Some("thread-1".into()),
                project_id: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(rendered.title, "Workspace Notes");
    assert_eq!(rendered.nodes.len(), 1);
    assert_eq!(rendered.nodes[0].kind, "stack");
    assert_eq!(
        rendered.nodes[0].id.as_deref(),
        Some("workspace-notes-root")
    );
    assert!(!rendered.nodes[0].children.is_empty());

    let action = service
        .invoke_panel_action(
            key,
            "notes-board",
            PluginPanelActionRequest {
                action_id: "workspace-notes.refresh".into(),
                payload: Some(json!({ "draft": "hello" })),
                thread_id: Some("thread-1".into()),
                project_id: None,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(action.ok);
    assert!(action.nodes.is_some());

    let settings = service.get_settings(key).await.unwrap();
    assert_eq!(settings.values["note_title"], json!("Workspace Notes"));
    let updated = service
        .update_settings(key, json!({ "note_title": "My Notes" }))
        .await
        .unwrap();
    assert_eq!(updated.values["note_title"], json!("My Notes"));

    // Disabled sandboxed-ui panels refuse to render until hot-enabled again.
    service.disable(key).await.unwrap();
    let error = service
        .render_panel(key, "notes-board", PluginPanelRenderRequest::default())
        .await
        .unwrap_err();
    assert_eq!(error.category(), "invalid_state");
    service.enable(key).await.unwrap();
    assert!(
        service
            .render_panel(key, "notes-board", PluginPanelRenderRequest::default())
            .await
            .is_ok()
    );

    // Archive install from a tar.gz package.
    let archive_source = temp.path().join("archive-source");
    write_declarative_plugin(&archive_source, "archived", "1.0.0");
    let archive_path = temp.path().join("archived-plugin.tar.gz");
    archive_directory(&archive_source, Some("archived"), &archive_path);
    let archive_report = service.validate_path(&archive_path).await;
    assert!(archive_report.valid, "{:?}", archive_report.checks);
    let archive_installed = service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Archive,
                location: archive_path.to_string_lossy().to_string(),
            },
            approve_access_growth: true,
            expected_catalog_commit: None,
        })
        .await
        .unwrap();
    let archived = archive_installed.plugin.unwrap();
    assert_eq!(archived.qualified_key, "acme.archived");
    assert_eq!(archived.status, PluginStatus::Active);
    assert_eq!(
        archived.source.unwrap().kind,
        PluginInstallSourceKind::Archive
    );
    assert!(
        plugin_store_dir(&data_dir, "acme.archived")
            .join("current")
            .is_file()
    );
}

#[tokio::test]
async fn first_run_bootstrap_installs_official_seed_and_uninstall_stays_dismissed() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let mut manifest = declarative_manifest("agent-team", "1.0.0");
    manifest["publisher"] = json!("braid");
    manifest["name"] = json!("Agent Team");
    repo.write_plugin(
        "plugins/agent-team",
        &manifest,
        &[("README.md", "# Seed\n")],
    );
    repo.commit("add seed plugin");
    let release = repo.release_entry(
        "plugins/agent-team",
        "declarative",
        &["settings:own"],
        Some("Seed release"),
    );
    let entry = repo.catalog_entry(
        "braid.agent-team",
        "Agent Team",
        "Seed plugin",
        &["agent-team"],
        true,
        "plugins/agent-team",
        vec![release],
    );
    repo.write_catalog(vec![entry]);

    assert!(!lockfile_path(&data_dir).exists());
    let config = PluginServiceConfig::new(&data_dir)
        .with_catalog_source(repo.url.clone(), repo.git_ref.clone())
        .with_bootstrap_official(true)
        .with_official_seed_plugins(vec!["braid.agent-team".into()]);
    let service = PluginService::new(config.clone()).await.unwrap();
    let listed = service.list_plugins().await.unwrap();
    assert_eq!(listed.plugins.len(), 1);
    assert_eq!(listed.plugins[0].qualified_key, "braid.agent-team");
    assert_eq!(listed.plugins[0].status, PluginStatus::Active);
    assert!(listed.plugins[0].installed);
    assert!(lockfile_path(&data_dir).is_file());
    assert!(
        service
            .list_audit(50)
            .entries
            .iter()
            .any(|entry| entry.actor == "bootstrap" && entry.outcome == "ok")
    );

    service.uninstall("braid.agent-team", false).await.unwrap();
    let (lockfile, _) = load_lockfile(&data_dir).unwrap();
    let entry = &lockfile.plugins["braid.agent-team"];
    assert!(entry.dismissed && entry.uninstalled && !entry.installed);

    // A later restart with the same lockfile must not force-reinstall the seed.
    let restarted = PluginService::new(config).await.unwrap();
    let listed = restarted.list_plugins().await.unwrap();
    assert_eq!(listed.plugins.len(), 1);
    assert!(!listed.plugins[0].installed);
    assert_eq!(listed.plugins[0].status, PluginStatus::Available);
    assert!(!plugin_store_dir(&data_dir, "braid.agent-team").exists());
    assert!(!restarted.is_plugin_active("braid.agent-team"));
}

#[tokio::test]
async fn settings_enforce_min_max_and_mask_secret_audit_values() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("guarded-source");
    let mut manifest = base_manifest("guarded", "acme", "Guarded", "1.0.0", "declarative");
    manifest["capabilities"] = json!(["settings:own"]);
    manifest["contributes"]["settings"] = json!([
        {
            "key": "threshold",
            "title": "Threshold",
            "type": "integer",
            "default": 5,
            "min": 1,
            "max": 10
        },
        {
            "key": "temperature",
            "title": "Temperature",
            "type": "number",
            "default": 0.5,
            "min": 0,
            "max": 1,
            "step": 0.1
        },
        {
            "key": "api_token",
            "title": "API token",
            "type": "string",
            "default": "",
            "secret": true
        }
    ]);
    write_plugin(&source, &manifest, &[("README.md", "# Guarded\n")]);

    let service = test_service(&data_dir).await;
    let key = "acme.guarded";
    service.install(local_request(&source)).await.unwrap();

    for (updates, expected) in [
        (json!({ "threshold": 0 }), "below the minimum"),
        (json!({ "threshold": 11 }), "above the maximum"),
        (json!({ "temperature": -0.1 }), "below the minimum"),
        (json!({ "temperature": 1.1 }), "above the maximum"),
    ] {
        let error = service.update_settings(key, updates).await.unwrap_err();
        assert_eq!(error.category(), "validation");
        assert!(
            error.to_string().contains(expected),
            "unexpected error: {error}"
        );
    }

    let updated = service
        .update_settings(key, json!({ "threshold": 10, "temperature": 0.4 }))
        .await
        .unwrap();
    assert_eq!(updated.values["threshold"], json!(10));
    assert_eq!(updated.values["temperature"], json!(0.4));

    service
        .update_settings(key, json!({ "api_token": "super-secret-value" }))
        .await
        .unwrap();
    let audit = service.list_audit(100);
    let latest = audit
        .entries
        .iter()
        .rev()
        .find(|entry| entry.plugin_key == key && entry.action == "settings_update")
        .expect("settings update audit entry");
    assert_eq!(latest.detail, "updated 1 secret setting(s)");
    assert!(!latest.detail.contains("api_token"));
    assert!(!latest.detail.contains("super-secret-value"));

    service
        .update_settings(
            key,
            json!({ "threshold": 7, "api_token": "another-secret" }),
        )
        .await
        .unwrap();
    let audit = service.list_audit(100);
    let latest = audit
        .entries
        .iter()
        .rev()
        .find(|entry| entry.plugin_key == key && entry.action == "settings_update")
        .expect("settings update audit entry");
    assert!(latest.detail.contains("threshold"), "{}", latest.detail);
    assert!(
        latest.detail.contains("1 secret setting(s)"),
        "{}",
        latest.detail
    );
    assert!(!latest.detail.contains("api_token"), "{}", latest.detail);
    for entry in &audit.entries {
        assert!(
            !entry.detail.contains("super-secret-value")
                && !entry.detail.contains("another-secret"),
            "secret setting value leaked into audit entry: {}",
            entry.detail
        );
    }
}

#[tokio::test]
async fn enable_disable_unknown_plugin_errors_are_structured() {
    let temp = tempfile::tempdir().unwrap();
    let service = test_service(&temp.path().join("data")).await;
    for error in [
        service.enable("missing.plugin").await.unwrap_err(),
        service.disable("missing.plugin").await.unwrap_err(),
        service.rollback("missing.plugin").await.unwrap_err(),
        service
            .uninstall("missing.plugin", false)
            .await
            .unwrap_err(),
        service.get_settings("missing.plugin").await.unwrap_err(),
    ] {
        assert!(matches!(error, PluginError::NotFound(_)), "{error}");
    }
}
