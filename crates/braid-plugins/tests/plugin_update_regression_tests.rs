#[path = "plugin_suite/common/mod.rs"]
pub mod common;

use std::fs;
use std::path::Path;

use braid_plugins::store::load_lockfile;
use braid_plugins::{PluginService, PluginServiceConfig};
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
        expected_catalog_commit: None,
    }
}

fn catalog_request(location: &str) -> PluginInstallRequest {
    PluginInstallRequest {
        source: PluginInstallSource {
            kind: PluginInstallSourceKind::Catalog,
            location: location.to_owned(),
        },
        approve_access_growth: true,
        expected_catalog_commit: None,
    }
}

fn sidecar_script(acks: &[&str]) -> String {
    let acks = serde_json::to_string(acks).unwrap();
    format!(
        r#"
let buffer = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {{
  buffer += chunk;
  let index = buffer.indexOf("\n");
  while (index !== -1) {{
    const line = buffer.slice(0, index).trim();
    buffer = buffer.slice(index + 1);
    index = buffer.indexOf("\n");
    if (!line) continue;
    const message = JSON.parse(line);
    let result = {{ ok: true }};
    if (message.method === "activate") {{
      result = {{ ok: true, capabilities_ack: {acks} }};
    }} else if (message.method === "deactivate") {{
      process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id: message.id, result: {{ ok: true }} }}) + "\n", () => process.exit(0));
      continue;
    }} else if (message.method === "panel.render") {{
      result = {{ title: "Demo", nodes: [] }};
    }} else if (message.method === "panel.action") {{
      result = {{ ok: true, message: null, nodes: [], close_dialog: false }};
    }} else if (message.method === "command.invoke") {{
      result = {{ ok: true, message: "ok", result: null, close_dialog: false }};
    }}
    process.stdout.write(JSON.stringify({{ jsonrpc: "2.0", id: message.id, result }}) + "\n");
  }}
}});
"#
    )
}

fn sidecar_manifest(version: &str, capabilities: Value) -> Value {
    let mut manifest = base_manifest("agent-team", "braid", "Agent Team", version, "sidecar");
    manifest["main"] = json!("bin/sidecar.mjs");
    manifest["capabilities"] = capabilities;
    manifest
}

#[tokio::test]
async fn installed_old_official_plugin_reports_update_and_enforces_access_growth() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));

    let old_manifest = sidecar_manifest("1.0.0", json!(["settings:own"]));
    repo.write_plugin(
        "plugins/agent-team",
        &old_manifest,
        &[
            ("README.md", "# Agent Team\n"),
            ("bin/sidecar.mjs", &sidecar_script(&["settings:own"])),
        ],
    );
    repo.commit("add old agent-team");
    let old_release = repo.release_entry(
        "plugins/agent-team",
        "sidecar",
        &["settings:own"],
        Some("Old Agent Team release"),
    );
    let old_entry = repo.catalog_entry(
        AGENT_TEAM_KEY,
        "Agent Team",
        "Old Agent Team release",
        &["agent-team"],
        true,
        "plugins/agent-team",
        vec![old_release.clone()],
    );
    repo.write_catalog(vec![old_entry]);
    let old_catalog_commit = repo.head();

    let old_service = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_source(repo.url.clone(), repo.git_ref.clone())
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

    // Publish the new release adding providers:read on the same repository.
    let new_manifest = sidecar_manifest("1.1.0", json!(["settings:own", "providers:read"]));
    repo.write_plugin(
        "plugins/agent-team",
        &new_manifest,
        &[
            ("README.md", "# Agent Team\n"),
            (
                "bin/sidecar.mjs",
                &sidecar_script(&["settings:own", "providers:read"]),
            ),
        ],
    );
    repo.commit("add new agent-team");
    let new_release = repo.release_entry(
        "plugins/agent-team",
        "sidecar",
        &["settings:own", "providers:read"],
        Some("New Agent Team release"),
    );
    let new_hash = new_release["contentHash"].as_str().unwrap().to_owned();
    let new_entry = repo.catalog_entry(
        AGENT_TEAM_KEY,
        "Agent Team",
        "New Agent Team release",
        &["agent-team"],
        true,
        "plugins/agent-team",
        vec![new_release, old_release],
    );
    repo.write_catalog(vec![new_entry]);
    let new_catalog_commit = repo.head();

    let service = PluginService::new(
        PluginServiceConfig::new(&data_dir)
            .with_catalog_source(repo.url.clone(), repo.git_ref.clone())
            .with_bootstrap_official(false),
    )
    .await
    .expect("fresh service starts");
    service.refresh_catalog().await.unwrap();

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
        Some(new_hash.as_str())
    );
    assert_eq!(
        summary.catalog_commit.as_deref(),
        Some(new_catalog_commit.as_str())
    );
    assert!(
        summary.access_growth,
        "old manifest missing providers:read must report access growth"
    );

    let blocked = service
        .update(AGENT_TEAM_KEY, false, None)
        .await
        .unwrap_err();
    assert_eq!(blocked.category(), "access_growth");
    assert!(
        blocked.to_string().contains("providers:read"),
        "access growth detail must name providers:read: {blocked}"
    );

    let updated = service
        .update(AGENT_TEAM_KEY, true, Some(&new_catalog_commit))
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
    assert_eq!(
        updated.catalog_commit.as_deref(),
        Some(new_catalog_commit.as_str())
    );
    let (lockfile, _) = load_lockfile(&data_dir).unwrap();
    assert_eq!(lockfile.plugins[AGENT_TEAM_KEY].version, "1.1.0");
    assert_eq!(
        lockfile.plugins[AGENT_TEAM_KEY].catalog_commit.as_deref(),
        Some(new_catalog_commit.as_str())
    );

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
    assert_eq!(
        lockfile.plugins[AGENT_TEAM_KEY].catalog_commit.as_deref(),
        Some(old_catalog_commit.as_str())
    );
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
            .without_catalog_source()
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

    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let mut target_manifest = declarative_manifest("agent-team", "1.1.0");
    target_manifest["publisher"] = json!("braid");
    target_manifest["name"] = json!("Agent Team");
    repo.write_plugin(
        "plugins/agent-team",
        &target_manifest,
        &[("README.md", "# Agent Team\n")],
    );
    repo.commit("add renamed agent-team");
    let release = repo.release_entry(
        "plugins/agent-team",
        "declarative",
        &["settings:own"],
        Some("Agent Team renamed"),
    );
    let entry = repo.catalog_entry(
        AGENT_TEAM_KEY,
        "Agent Team",
        "Renamed official plugin",
        &["agent-team"],
        true,
        "plugins/agent-team",
        vec![release],
    );
    repo.write_catalog(vec![entry]);

    let migrated = PluginService::prepare(repo.config(&data_dir))
        .await
        .expect("prepare migrated service");
    migrated.refresh_catalog().await.expect("refresh catalog");
    migrated.start().await.expect("migrated service starts");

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

    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let drifted_hash = "b".repeat(64);
    let release = repo.release_entry_for(
        "plugins/missing",
        &"c".repeat(40),
        "1.0.0",
        &drifted_hash,
        "declarative",
        &["settings:own"],
        Some("Same version republished"),
    );
    let entry = repo.catalog_entry(
        AGENT_TEAM_KEY,
        "Agent Team",
        "Same version drift",
        &["agent-team"],
        true,
        "plugins/missing",
        vec![release],
    );
    repo.write_catalog(vec![entry]);

    let service = PluginService::new(repo.config(&data_dir)).await.unwrap();
    service.refresh_catalog().await.unwrap();
    service.install(local_request(&source)).await.unwrap();
    let installed_hash = load_lockfile(&data_dir).unwrap().0.plugins[AGENT_TEAM_KEY]
        .content_hash
        .clone();

    assert_ne!(installed_hash, drifted_hash);
    let listed = service.list_plugins().await.unwrap();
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
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));

    // Manifest version differs from the selected catalog release version.
    let missing_package = repo.dir.join("packages/missing-release");
    write_plugin(
        &missing_package,
        &declarative_manifest("missing-release", "1.5.0"),
        &[("README.md", "# Missing\n")],
    );
    repo.commit("add missing-release plugin");
    let missing_hash = braid_plugins::validate_plugin_directory(&missing_package)
        .content_hash
        .expect("missing-release hash");
    let missing_release = repo.release_entry_for(
        "packages/missing-release",
        &repo.head(),
        "1.0.0",
        &missing_hash,
        "declarative",
        &["settings:own"],
        None,
    );

    // Catalog release capabilities differ from the manifest (providers:read drift).
    let drift_package = repo.dir.join("packages/capability-drift");
    let mut drift_manifest = base_manifest("capability-drift", "acme", "Drift", "1.0.0", "sidecar");
    drift_manifest["main"] = json!("bin/sidecar.mjs");
    drift_manifest["capabilities"] = json!(["providers:read"]);
    write_plugin(
        &drift_package,
        &drift_manifest,
        &[("bin/sidecar.mjs", "// noop\n")],
    );
    repo.commit("add capability-drift plugin");
    let drift_hash = braid_plugins::validate_plugin_directory(&drift_package)
        .content_hash
        .expect("capability-drift hash");
    let drift_release = repo.release_entry_for(
        "packages/capability-drift",
        &repo.head(),
        "1.0.0",
        &drift_hash,
        "sidecar",
        &[],
        None,
    );

    let catalog_entries = vec![
        repo.catalog_entry(
            "acme.missing-release",
            "Missing Release",
            "Manifest version absent from releases",
            &[],
            false,
            "packages/missing-release",
            vec![missing_release],
        ),
        repo.catalog_entry(
            "acme.capability-drift",
            "Capability Drift",
            "Catalog release missing providers:read",
            &[],
            false,
            "packages/capability-drift",
            vec![drift_release],
        ),
    ];
    repo.write_catalog(catalog_entries);
    let service = repo.service(&data_dir).await;

    let missing_error = service
        .install(catalog_request("acme.missing-release"))
        .await
        .expect_err("catalog install without matching release must be rejected");
    assert_eq!(missing_error.category(), "validation");
    assert!(
        missing_error
            .to_string()
            .contains("does not match manifest"),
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
