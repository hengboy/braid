use crate::common;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use braid_plugins::{PluginService, PluginServiceConfig};
use braid_protocol::plugin::{
    PluginCapability, PluginExecutionProfile, PluginInstallRequest, PluginInstallSource,
    PluginInstallSourceKind, PluginSkillContribution, PluginStatus,
};
use common::*;
use serde_json::{Value, json};

fn write_package(root: &Path, manifest: &Value, readme: Option<&str>) {
    let files: Vec<(&str, &str)> = readme
        .map(|text| vec![("README.md", text)])
        .unwrap_or_default();
    write_plugin(root, manifest, &files);
}

fn release(
    version: &str,
    changelog: Option<&str>,
    execution: &str,
    capabilities: &[&str],
) -> Value {
    let mut value = json!({
        "version": version,
        "execution": execution,
        "minimumBraid": "0.1.0",
        "capabilities": capabilities,
    });
    if let Some(changelog) = changelog {
        value["changelog"] = json!(changelog);
    }
    value
}

fn catalog_entry(id: &str, path: &str, releases: Vec<Value>) -> Value {
    json!({
        "id": id,
        "name": "Demo",
        "description": "Demo plugin",
        "categories": ["test"],
        "official": false,
        "source": { "kind": "local-path", "path": path },
        "releases": releases,
    })
}

fn write_catalog(path: &Path, entries: Vec<Value>) {
    let document = json!({
        "schema": "braid-catalog",
        "name": "Test Catalog",
        "owner": "acme",
        "plugins": entries,
    });
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_string_pretty(&document).unwrap()).unwrap();
}

async fn service_with_catalog(data_dir: &Path, catalog: &Path) -> Arc<PluginService> {
    PluginService::new(
        PluginServiceConfig::new(data_dir)
            .with_catalog_paths(vec![catalog.to_path_buf()])
            .with_bootstrap_official(false),
    )
    .await
    .expect("service must start")
}

#[tokio::test]
async fn catalog_only_summary_enriches_manifest_contributes_and_readme() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let catalog_path = temp.path().join("catalog").join("braid-catalog.json");
    let package = temp.path().join("packages").join("notes");
    let mut manifest = declarative_manifest("notes", "1.0.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/notes-capture", "description": "Capture a workspace note." }
    ]);
    write_package(&package, &manifest, Some("  # Notes\r\n\r\nBody  \n"));

    write_catalog(
        &catalog_path,
        vec![
            catalog_entry(
                "acme.notes",
                "../packages/notes",
                vec![
                    release(
                        "1.0.0",
                        Some("Latest release"),
                        "declarative",
                        &["settings:own"],
                    ),
                    release(
                        "0.9.0",
                        Some("Initial release"),
                        "declarative",
                        &["settings:own"],
                    ),
                ],
            ),
            catalog_entry(
                "acme.mismatch",
                "../packages/notes",
                vec![release(
                    "2.0.0",
                    Some("Version mismatch"),
                    "declarative",
                    &["settings:own"],
                )],
            ),
        ],
    );

    let service = service_with_catalog(&data_dir, &catalog_path).await;
    let listed = service.list_plugins().await.unwrap();
    let notes = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == "acme.notes")
        .expect("catalog entry summary");
    assert!(!notes.installed);
    assert_eq!(notes.status, PluginStatus::Available);
    assert_eq!(notes.manifest, None);
    assert_eq!(
        notes.contributes.skills,
        vec![PluginSkillContribution {
            name: "/notes-capture".into(),
            description: "Capture a workspace note.".into(),
        }]
    );
    assert_eq!(notes.readme.as_deref(), Some("# Notes\n\nBody"));
    assert_eq!(
        notes
            .release_notes
            .iter()
            .map(|note| (note.version.as_str(), note.changelog.as_str()))
            .collect::<Vec<_>>(),
        vec![("1.0.0", "Latest release"), ("0.9.0", "Initial release"),]
    );
    assert_eq!(
        notes.latest_execution,
        Some(PluginExecutionProfile::Declarative)
    );
    assert_eq!(
        notes.latest_capabilities,
        vec![PluginCapability::SettingsOwn]
    );
    assert_eq!(notes.changelog.as_deref(), Some("Latest release"));

    let mismatch = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == "acme.mismatch")
        .expect("mismatched catalog entry summary");
    assert_eq!(mismatch.manifest, None);
    assert!(mismatch.contributes.skills.is_empty());
    assert_eq!(mismatch.readme, None);
    assert_eq!(
        mismatch
            .release_notes
            .iter()
            .map(|note| note.version.as_str())
            .collect::<Vec<_>>(),
        vec!["2.0.0"]
    );
    assert_eq!(
        mismatch.latest_execution,
        Some(PluginExecutionProfile::Declarative)
    );
    assert_eq!(
        mismatch.latest_capabilities,
        vec![PluginCapability::SettingsOwn]
    );
}

#[tokio::test]
async fn installed_summary_projects_readme_release_notes_and_update_candidates() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let catalog_path = temp.path().join("catalog").join("braid-catalog.json");
    let package = temp.path().join("packages").join("demo");
    let mut manifest = declarative_manifest("demo", "1.0.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/demo-skill", "description": "Demo skill." }
    ]);
    write_package(&package, &manifest, Some("# Demo\n\nOne\n"));
    write_catalog(
        &catalog_path,
        vec![catalog_entry(
            "acme.demo",
            "../packages/demo",
            vec![
                release(
                    "1.1.0",
                    Some("Release two"),
                    "declarative",
                    &["settings:own"],
                ),
                release(
                    "1.0.0",
                    Some("Release one"),
                    "declarative",
                    &["settings:own"],
                ),
                release(
                    "0.9.0",
                    Some("Release zero"),
                    "declarative",
                    &["settings:own"],
                ),
            ],
        )],
    );

    let service = service_with_catalog(&data_dir, &catalog_path).await;
    service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "acme.demo".into(),
            },
            approve_access_growth: true,
        })
        .await
        .expect("catalog install must succeed");

    // A catalog rewrite for the installed version must not override the installed changelog.
    write_catalog(
        &catalog_path,
        vec![catalog_entry(
            "acme.demo",
            "../packages/demo",
            vec![
                release(
                    "1.1.0",
                    Some("Release two"),
                    "declarative",
                    &["settings:own"],
                ),
                release(
                    "1.0.0",
                    Some("Catalog rewrite"),
                    "declarative",
                    &["settings:own"],
                ),
                release(
                    "0.9.0",
                    Some("Release zero"),
                    "declarative",
                    &["settings:own"],
                ),
            ],
        )],
    );

    let listed = service.list_plugins().await.unwrap();
    let installed = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == "acme.demo")
        .expect("installed summary");
    assert!(installed.installed);
    assert_eq!(installed.version, "1.0.0");
    assert_eq!(installed.latest_version.as_deref(), Some("1.1.0"));
    assert_eq!(installed.readme.as_deref(), Some("# Demo\n\nOne"));
    assert_eq!(
        installed.contributes.skills,
        vec![PluginSkillContribution {
            name: "/demo-skill".into(),
            description: "Demo skill.".into(),
        }]
    );
    assert_eq!(
        installed
            .release_notes
            .iter()
            .map(|note| (note.version.as_str(), note.changelog.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("1.1.0", "Release two"),
            ("1.0.0", "Release one"),
            ("0.9.0", "Release zero"),
        ]
    );
    assert_eq!(
        installed.latest_execution,
        Some(PluginExecutionProfile::Declarative)
    );
    assert_eq!(
        installed.latest_capabilities,
        vec![PluginCapability::SettingsOwn]
    );
    assert_eq!(
        listed
            .plugins
            .iter()
            .filter(|plugin| plugin.qualified_key == "acme.demo")
            .count(),
        1,
        "installed entries must not also appear as available"
    );

    // Updating to the latest release refreshes the README and clears candidate fields.
    let mut manifest = declarative_manifest("demo", "1.1.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/demo-skill-two", "description": "Updated skill." }
    ]);
    write_package(&package, &manifest, Some("# Demo\n\nTwo\n"));
    service.update("acme.demo", false).await.unwrap();
    let listed = service.list_plugins().await.unwrap();
    let installed = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == "acme.demo")
        .expect("updated summary");
    assert_eq!(installed.version, "1.1.0");
    assert_eq!(installed.latest_version, None);
    assert_eq!(installed.readme.as_deref(), Some("# Demo\n\nTwo"));
    assert_eq!(
        installed
            .contributes
            .skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect::<Vec<_>>(),
        vec!["/demo-skill-two"]
    );
    assert_eq!(
        installed
            .release_notes
            .iter()
            .map(|note| (note.version.as_str(), note.changelog.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("1.1.0", "Release two"),
            ("1.0.0", "Catalog rewrite"),
            ("0.9.0", "Release zero"),
        ]
    );
    assert_eq!(installed.latest_execution, None);
    assert!(installed.latest_capabilities.is_empty());
}

#[tokio::test]
async fn installed_release_notes_fall_back_to_installed_changelog() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let catalog_path = temp.path().join("catalog").join("braid-catalog.json");
    let package = temp.path().join("packages").join("fallback");
    let manifest = declarative_manifest("fallback", "1.0.0");
    write_package(&package, &manifest, None);
    write_catalog(
        &catalog_path,
        vec![catalog_entry(
            "acme.fallback",
            "../packages/fallback",
            vec![release(
                "1.0.0",
                Some("Only note"),
                "declarative",
                &["settings:own"],
            )],
        )],
    );
    let service = service_with_catalog(&data_dir, &catalog_path).await;
    service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "acme.fallback".into(),
            },
            approve_access_growth: true,
        })
        .await
        .expect("catalog install must succeed");

    // Catalog notes disappear, so the installed changelog projects as a single note.
    write_catalog(
        &catalog_path,
        vec![catalog_entry(
            "acme.fallback",
            "../packages/fallback",
            vec![
                release("1.1.0", None, "declarative", &["settings:own"]),
                release("1.0.0", None, "declarative", &["settings:own"]),
            ],
        )],
    );
    let listed = service.list_plugins().await.unwrap();
    let installed = &listed.plugins[0];
    assert_eq!(installed.readme, None);
    assert_eq!(
        installed
            .release_notes
            .iter()
            .map(|note| (note.version.as_str(), note.changelog.as_str()))
            .collect::<Vec<_>>(),
        vec![("1.0.0", "Only note")]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn catalog_only_summary_rejects_symlinked_package_directory() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let catalog_path = temp.path().join("catalog").join("braid-catalog.json");
    let package = temp.path().join("packages").join("linked");
    let mut manifest = declarative_manifest("linked", "1.0.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/linked-skill", "description": "Linked skill." }
    ]);
    write_package(&package, &manifest, Some("# Linked\n"));
    let link = temp.path().join("packages").join("linked-link");
    std::os::unix::fs::symlink(&package, &link).unwrap();
    write_catalog(
        &catalog_path,
        vec![catalog_entry(
            "acme.linked",
            "../packages/linked-link",
            vec![release(
                "1.0.0",
                Some("Linked release"),
                "declarative",
                &["settings:own"],
            )],
        )],
    );
    let service = service_with_catalog(&data_dir, &catalog_path).await;
    let listed = service.list_plugins().await.unwrap();
    let linked = &listed.plugins[0];
    assert_eq!(linked.qualified_key, "acme.linked");
    assert_eq!(linked.readme, None);
    assert!(linked.contributes.skills.is_empty());
    assert_eq!(
        linked
            .release_notes
            .iter()
            .map(|note| note.version.as_str())
            .collect::<Vec<_>>(),
        vec!["1.0.0"]
    );
}
