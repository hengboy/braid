#[path = "plugin_suite/common/mod.rs"]
pub mod common;

use std::fs;
use std::path::{Path, PathBuf};

use braid_plugins::store::load_lockfile;
use braid_plugins::{PluginService, PluginServiceConfig, load_catalog_file};
use braid_protocol::plugin::{PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind};
use common::*;
use serde_json::{Value, json};

const AGENT_TEAM_KEY: &str = "braid.agent-team";

fn local_request(path: &Path) -> PluginInstallRequest {
    PluginInstallRequest {
        source: PluginInstallSource {
            kind: PluginInstallSourceKind::LocalPath,
            location: path.to_string_lossy().to_string(),
        },
        approve_access_growth: true,
    }
}

fn catalog_request(location: &str) -> PluginInstallRequest {
    PluginInstallRequest {
        source: PluginInstallSource {
            kind: PluginInstallSourceKind::Catalog,
            location: location.to_owned(),
        },
        approve_access_growth: true,
    }
}

fn copy_dir(source: &Path, dest: &Path) {
    fs::create_dir_all(dest).unwrap_or_else(|error| panic!("create {}: {error}", dest.display()));
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = dest.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn write_catalog(path: &Path, plugins: Vec<Value>) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let catalog = json!({
        "schema": "braid-catalog",
        "name": "Regression Catalog",
        "owner": "braid",
        "plugins": plugins,
    });
    fs::write(path, serde_json::to_string_pretty(&catalog).unwrap()).unwrap();
}

/// Build a temp copy of the official Agent Team plugin rewound to the 1.0.0 manifest that
/// lacks `providers:read`, together with a temp catalog publishing that old release.
fn build_old_agent_team(root: &Path) -> (PathBuf, Vec<String>) {
    let old_dir = root.join("old-agent-team");
    copy_dir(&official_plugin_dir("agent-team"), &old_dir);
    let manifest_path = old_dir.join("braid-plugin.json");
    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["version"] = json!("1.0.0");
    let old_capabilities: Vec<Value> = manifest["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|value| value.as_str() != Some("providers:read"))
        .cloned()
        .collect();
    manifest["capabilities"] = Value::Array(old_capabilities.clone());
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let sidecar_path = old_dir.join("bin").join("agent-team-sidecar.mjs");
    let sidecar = fs::read_to_string(&sidecar_path).unwrap();
    let trimmed = sidecar.replace("  \"providers:read\",\n", "");
    assert_ne!(
        trimmed, sidecar,
        "old sidecar fixture must trim providers:read acknowledgment"
    );
    fs::write(&sidecar_path, trimmed).unwrap();

    let capability_strings: Vec<String> = old_capabilities
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect();

    let catalog_path = root.join("catalog").join("braid-catalog.json");
    write_catalog(
        &catalog_path,
        vec![json!({
            "id": AGENT_TEAM_KEY,
            "name": "Agent Team",
            "description": "Old Agent Team release",
            "categories": ["agent-team"],
            "official": true,
            "source": {
                "kind": "local-path",
                "path": old_dir.to_string_lossy()
            },
            "releases": [{
                "version": "1.0.0",
                "execution": "sidecar",
                "minimumBraid": "0.1.0",
                "changelog": "Old Agent Team release",
                "capabilities": capability_strings
            }]
        })],
    );
    (catalog_path, capability_strings)
}

#[tokio::test]
async fn installed_old_official_plugin_reports_update_and_enforces_access_growth() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let root = temp.path().join("fixtures");
    let (old_catalog_path, _) = build_old_agent_team(&root);

    // Install the old 1.0.0 release through a real temp catalog so lockfile and store are real.
    let old_service = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(vec![old_catalog_path])
            .with_bootstrap_official(true),
    )
    .await
    .expect("old agent-team service starts");
    let old_listed = old_service.list_plugins().await.unwrap();
    let old_summary = old_listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == AGENT_TEAM_KEY)
        .expect("old agent-team installed");
    assert_eq!(old_summary.version, "1.0.0");
    assert!(
        !old_summary
            .capabilities
            .contains(&braid_protocol::plugin::PluginCapability::ProvidersRead)
    );
    drop(old_service);

    // Start a fresh service against the real official 1.1.0 catalog on the same data dir.
    let service = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(vec![official_catalog_path()])
            .with_bootstrap_official(false),
    )
    .await
    .expect("fresh service starts");

    let official_catalog = load_catalog_file(&official_catalog_path()).unwrap();
    let official_entry = official_catalog
        .plugins
        .iter()
        .find(|entry| entry.id == AGENT_TEAM_KEY)
        .unwrap();
    let latest_release = official_entry
        .releases
        .iter()
        .find(|release| release.version == "1.1.0")
        .expect("official 1.1.0 release");
    let latest_hash = latest_release.content_hash.clone().unwrap();

    let listed = service.list_plugins().await.unwrap();
    let summary = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == AGENT_TEAM_KEY)
        .unwrap();
    assert_eq!(summary.version, "1.0.0");
    assert_eq!(summary.latest_version.as_deref(), Some("1.1.0"));
    assert_eq!(
        summary.latest_content_hash.as_deref(),
        Some(latest_hash.as_str())
    );
    assert!(
        summary.access_growth,
        "old manifest missing providers:read must report access growth"
    );

    let blocked = service.update(AGENT_TEAM_KEY, false).await.unwrap_err();
    assert_eq!(blocked.category(), "access_growth");
    assert!(
        blocked.to_string().contains("providers:read"),
        "access growth detail must name providers:read: {blocked}"
    );

    let updated = service
        .update(AGENT_TEAM_KEY, true)
        .await
        .unwrap()
        .plugin
        .unwrap();
    assert_eq!(updated.version, "1.1.0");
    assert_eq!(updated.previous_version.as_deref(), Some("1.0.0"));
    assert!(
        updated
            .capabilities
            .contains(&braid_protocol::plugin::PluginCapability::ProvidersRead)
    );
    let (lockfile, _) = load_lockfile(&data_dir).unwrap();
    assert_eq!(lockfile.plugins[AGENT_TEAM_KEY].version, "1.1.0");

    let rolled = service
        .rollback(AGENT_TEAM_KEY)
        .await
        .unwrap()
        .plugin
        .unwrap();
    assert_eq!(rolled.version, "1.0.0");
    assert_eq!(rolled.previous_version.as_deref(), Some("1.1.0"));
    let (lockfile, _) = load_lockfile(&data_dir).unwrap();
    assert_eq!(lockfile.plugins[AGENT_TEAM_KEY].version, "1.0.0");
}

#[tokio::test]
async fn legacy_collaboration_plugin_migrates_to_agent_team_on_startup() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");

    let legacy_source = temp.path().join("legacy-collaboration");
    let mut legacy_manifest = declarative_manifest("collaboration", "1.1.0");
    legacy_manifest["publisher"] = json!("braid");
    legacy_manifest["name"] = json!("Collaboration");
    write_plugin(
        &legacy_source,
        &legacy_manifest,
        &[("README.md", "# Collaboration\n")],
    );

    let old_service = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(Vec::new())
            .with_bootstrap_official(false),
    )
    .await
    .expect("legacy service starts");
    old_service
        .install(local_request(&legacy_source))
        .await
        .expect("legacy plugin installs");
    drop(old_service);

    let legacy_kv = data_dir
        .join("plugins-data")
        .join("braid.collaboration")
        .join("kv");
    fs::create_dir_all(&legacy_kv).unwrap();
    fs::write(legacy_kv.join("marker.txt"), "keep").unwrap();

    let target_source = temp.path().join("agent-team-target");
    let mut target_manifest = declarative_manifest("agent-team", "1.1.0");
    target_manifest["publisher"] = json!("braid");
    target_manifest["name"] = json!("Agent Team");
    write_plugin(
        &target_source,
        &target_manifest,
        &[("README.md", "# Agent Team\n")],
    );
    let catalog_path = temp.path().join("catalog").join("braid-catalog.json");
    write_catalog(
        &catalog_path,
        vec![json!({
            "id": AGENT_TEAM_KEY,
            "name": "Agent Team",
            "description": "Renamed official plugin",
            "categories": ["agent-team"],
            "official": true,
            "source": {
                "kind": "local-path",
                "path": target_source.to_string_lossy()
            },
            "releases": [{
                "version": "1.1.0",
                "execution": "declarative",
                "minimumBraid": "0.1.0",
                "changelog": "Agent Team renamed",
                "capabilities": ["settings:own"]
            }]
        })],
    );

    let migrated = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(vec![catalog_path])
            .with_bootstrap_official(false),
    )
    .await
    .expect("migrated service starts");

    let lockfile = load_lockfile(&data_dir).unwrap().0;
    assert!(
        !lockfile.plugins.contains_key("braid.collaboration"),
        "legacy plugin key must be removed: {:?}",
        lockfile.plugins.keys().collect::<Vec<_>>()
    );
    let entry = lockfile
        .plugins
        .get(AGENT_TEAM_KEY)
        .expect("renamed plugin must be installed");
    assert!(entry.enabled && entry.is_installed());
    assert!(migrated.is_plugin_active(AGENT_TEAM_KEY));
    assert!(
        !data_dir
            .join("plugins")
            .join("braid.collaboration")
            .exists()
    );
    assert_eq!(
        fs::read_to_string(
            data_dir
                .join("plugins-data")
                .join(AGENT_TEAM_KEY)
                .join("kv")
                .join("marker.txt")
        )
        .unwrap(),
        "keep"
    );
}

#[tokio::test]
async fn same_version_content_hash_drift_reports_update() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("drift");
    let mut manifest = declarative_manifest("agent-team", "1.0.0");
    manifest["publisher"] = json!("braid");
    manifest["name"] = json!("Agent Team");
    write_plugin(&source, &manifest, &[("README.md", "# Drift\n")]);

    let service = PluginService::new(PluginServiceConfig::new(&data_dir))
        .await
        .unwrap();
    service.install(local_request(&source)).await.unwrap();
    let installed_hash = load_lockfile(&data_dir).unwrap().0.plugins[AGENT_TEAM_KEY]
        .content_hash
        .clone();

    let drifted_hash = "b".repeat(64);
    assert_ne!(installed_hash, drifted_hash);
    let catalog_path = temp.path().join("catalog").join("braid-catalog.json");
    write_catalog(
        &catalog_path,
        vec![json!({
            "id": AGENT_TEAM_KEY,
            "name": "Agent Team",
            "description": "Same version drift",
            "categories": ["agent-team"],
            "official": true,
            "source": {
                "kind": "local-path",
                "path": source.to_string_lossy()
            },
            "releases": [{
                "version": "1.0.0",
                "contentHash": drifted_hash,
                "execution": "declarative",
                "minimumBraid": "0.1.0",
                "changelog": "Same version republished",
                "capabilities": ["settings:own"]
            }]
        })],
    );

    let restarted = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(vec![catalog_path])
            .with_bootstrap_official(false),
    )
    .await
    .unwrap();
    let listed = restarted.list_plugins().await.unwrap();
    let summary = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == AGENT_TEAM_KEY)
        .unwrap();
    assert_eq!(summary.version, "1.0.0");
    assert_eq!(
        summary.latest_version.as_deref(),
        Some("1.0.0"),
        "same-version content drift must still report an update"
    );
    assert_eq!(
        summary.latest_content_hash.as_deref(),
        Some(drifted_hash.as_str())
    );
    assert_eq!(
        summary.content_hash.as_deref(),
        Some(installed_hash.as_str())
    );
    assert!(
        summary.latest_content_hash != summary.content_hash,
        "frontend can detect same-version drift by comparing hashes"
    );
    assert!(!summary.access_growth);
}

#[tokio::test]
async fn catalog_release_verification_rejects_missing_version_and_capability_drift() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");

    // Manifest version absent from catalog releases.
    let missing_source = temp.path().join("missing-release");
    write_plugin(
        &missing_source,
        &declarative_manifest("missing-release", "1.5.0"),
        &[("README.md", "# Missing\n")],
    );

    // Catalog release capabilities differ from the manifest (providers:read drift).
    let drift_source = temp.path().join("capability-drift");
    let mut drift_manifest = base_manifest("capability-drift", "acme", "Drift", "1.0.0", "sidecar");
    drift_manifest["main"] = json!("bin/sidecar.mjs");
    drift_manifest["capabilities"] = json!(["providers:read"]);
    write_plugin(
        &drift_source,
        &drift_manifest,
        &[("bin/sidecar.mjs", "// noop\n")],
    );

    let catalog_path = temp.path().join("catalog").join("braid-catalog.json");
    write_catalog(
        &catalog_path,
        vec![
            json!({
                "id": "acme.missing-release",
                "name": "Missing Release",
                "description": "Manifest version absent from releases",
                "categories": [],
                "official": false,
                "source": {
                    "kind": "local-path",
                    "path": missing_source.to_string_lossy()
                },
                "releases": [{
                    "version": "1.0.0",
                    "execution": "declarative",
                    "minimumBraid": "0.1.0",
                    "capabilities": ["settings:own"]
                }]
            }),
            json!({
                "id": "acme.capability-drift",
                "name": "Capability Drift",
                "description": "Catalog release missing providers:read",
                "categories": [],
                "official": false,
                "source": {
                    "kind": "local-path",
                    "path": drift_source.to_string_lossy()
                },
                "releases": [{
                    "version": "1.0.0",
                    "execution": "sidecar",
                    "minimumBraid": "0.1.0",
                    "capabilities": []
                }]
            }),
        ],
    );

    let service = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_paths(vec![catalog_path])
            .with_bootstrap_official(false),
    )
    .await
    .unwrap();

    let missing_error = service
        .install(catalog_request("acme.missing-release"))
        .await
        .expect_err("catalog install without matching release must be rejected");
    assert_eq!(missing_error.category(), "validation");
    assert!(
        missing_error.to_string().contains("no release"),
        "{missing_error}"
    );

    let drift_error = service
        .install(catalog_request("acme.capability-drift"))
        .await
        .expect_err("catalog capability drift must be rejected");
    assert_eq!(drift_error.category(), "validation");
    let drift_text = drift_error.to_string();
    assert!(drift_text.contains("do not match manifest"), "{drift_text}");
    assert!(drift_text.contains("providers:read"), "{drift_text}");

    let audit = service.list_audit(100);
    assert!(
        audit.entries.iter().any(|entry| {
            entry.plugin_key == "acme.missing-release"
                && entry.action == "install"
                && entry.outcome == "blocked"
        }),
        "{:?}",
        audit.entries
    );
    assert!(
        audit.entries.iter().any(|entry| {
            entry.plugin_key == "acme.capability-drift"
                && entry.action == "install"
                && entry.outcome == "blocked"
        }),
        "{:?}",
        audit.entries
    );
}
