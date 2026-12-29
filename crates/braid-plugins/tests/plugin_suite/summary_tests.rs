use crate::common;

use std::path::Path;

use braid_plugins::PluginService;
use braid_protocol::plugin::{
    PluginCapability, PluginExecutionProfile, PluginInstallRequest, PluginInstallSource,
    PluginInstallSourceKind, PluginSkillContribution, PluginStatus,
};
use common::*;
use serde_json::json;

fn write_package(root: &Path, manifest: &serde_json::Value, readme: Option<&str>) {
    let files: Vec<(&str, &str)> = readme
        .map(|text| vec![("README.md", text)])
        .unwrap_or_default();
    write_plugin(root, manifest, &files);
}

async fn service_with_catalog(data_dir: &Path, repo: &PluginRepo) -> std::sync::Arc<PluginService> {
    repo.service(data_dir).await
}

#[tokio::test]
async fn catalog_only_summary_enriches_manifest_contributes_and_readme() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let package = repo.dir.join("packages/notes");
    let mut manifest = declarative_manifest("notes", "1.0.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/notes-capture", "description": "Capture a workspace note." }
    ]);
    write_package(&package, &manifest, Some("  # Notes\r\n\r\nBody  \n"));
    repo.commit("add notes package");
    let latest_release = repo.release_entry(
        "packages/notes",
        "declarative",
        &["settings:own"],
        Some("Latest release"),
    );
    let hash = latest_release["contentHash"].as_str().unwrap().to_owned();
    let commit = latest_release["commit"].as_str().unwrap().to_owned();
    let initial_release = repo.release_entry_for(
        "packages/notes",
        &commit,
        "0.9.0",
        &hash,
        "declarative",
        &["settings:own"],
        Some("Initial release"),
    );
    let mismatch_release = repo.release_entry_for(
        "packages/notes",
        &commit,
        "2.0.0",
        &hash,
        "declarative",
        &["settings:own"],
        Some("Version mismatch"),
    );
    let entries = vec![
        repo.catalog_entry(
            "acme.notes",
            "Demo",
            "Demo plugin",
            &["test"],
            false,
            "packages/notes",
            vec![latest_release, initial_release],
        ),
        repo.catalog_entry(
            "acme.mismatch",
            "Mismatch",
            "Mismatched plugin",
            &["test"],
            false,
            "packages/notes",
            vec![mismatch_release],
        ),
    ];
    repo.write_catalog(entries);
    let catalog_commit = repo.head();

    let service = service_with_catalog(&data_dir, &repo).await;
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
        notes.catalog_commit.as_deref(),
        Some(catalog_commit.as_str())
    );
    assert_eq!(notes.catalog_source_url.as_deref(), Some(repo.url.as_str()));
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
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let package = repo.dir.join("packages/demo");
    let mut manifest = declarative_manifest("demo", "1.0.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/demo-skill", "description": "Demo skill." }
    ]);
    write_package(&package, &manifest, Some("# Demo\n\nOne\n"));
    repo.commit("add demo 1.0.0");
    let release_one = repo.release_entry(
        "packages/demo",
        "declarative",
        &["settings:own"],
        Some("Release one"),
    );
    let entry_one = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "packages/demo",
        vec![release_one.clone()],
    );
    repo.write_catalog(vec![entry_one]);
    let first_catalog_commit = repo.head();

    let service = service_with_catalog(&data_dir, &repo).await;
    service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "acme.demo".into(),
            },
            approve_access_growth: true,
            expected_catalog_commit: Some(first_catalog_commit),
        })
        .await
        .expect("catalog install must succeed");

    // Publish 1.1.0 at a newer commit while retaining the 1.0.0 release history.
    let mut manifest = declarative_manifest("demo", "1.1.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/demo-skill-two", "description": "Updated skill." }
    ]);
    write_package(&package, &manifest, Some("# Demo\n\nTwo\n"));
    repo.commit("add demo 1.1.0");
    let release_two = repo.release_entry(
        "packages/demo",
        "declarative",
        &["settings:own"],
        Some("Release two"),
    );
    let release_zero = repo.release_entry_for(
        "packages/demo",
        release_one["commit"].as_str().unwrap(),
        "0.9.0",
        release_one["contentHash"].as_str().unwrap(),
        "declarative",
        &["settings:own"],
        Some("Release zero"),
    );
    let entry_two = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "packages/demo",
        vec![
            release_two.clone(),
            release_one.clone(),
            release_zero.clone(),
        ],
    );
    repo.write_catalog(vec![entry_two]);
    service.refresh_catalog().await.unwrap();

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

    // A catalog rewrite for the installed version must not override the installed changelog.
    let mut rewritten_one = release_one.clone();
    rewritten_one["changelog"] = json!("Catalog rewrite");
    let entry_rewritten = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "packages/demo",
        vec![release_two.clone(), rewritten_one, release_zero.clone()],
    );
    repo.write_catalog(vec![entry_rewritten]);
    service.refresh_catalog().await.unwrap();
    let listed = service.list_plugins().await.unwrap();
    let installed = listed
        .plugins
        .iter()
        .find(|plugin| plugin.qualified_key == "acme.demo")
        .expect("installed summary after rewrite");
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

    // Updating to the latest release refreshes the README and clears candidate fields.
    service.update("acme.demo", false, None).await.unwrap();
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
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let package = repo.dir.join("packages/fallback");
    let manifest = declarative_manifest("fallback", "1.0.0");
    write_package(&package, &manifest, None);
    repo.commit("add fallback plugin");
    let release_one = repo.release_entry(
        "packages/fallback",
        "declarative",
        &["settings:own"],
        Some("Only note"),
    );
    let hash = release_one["contentHash"].as_str().unwrap().to_owned();
    let commit = release_one["commit"].as_str().unwrap().to_owned();
    let entry = repo.catalog_entry(
        "acme.fallback",
        "Fallback",
        "Fallback plugin",
        &["test"],
        false,
        "packages/fallback",
        vec![release_one],
    );
    repo.write_catalog(vec![entry]);
    let service = service_with_catalog(&data_dir, &repo).await;
    service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "acme.fallback".into(),
            },
            approve_access_growth: true,
            expected_catalog_commit: Some(repo.head()),
        })
        .await
        .expect("catalog install must succeed");

    // Catalog notes disappear, so the installed changelog projects as a single note.
    let release_next = repo.release_entry_for(
        "packages/fallback",
        &commit,
        "1.1.0",
        &hash,
        "declarative",
        &["settings:own"],
        None,
    );
    let release_current = repo.release_entry_for(
        "packages/fallback",
        &commit,
        "1.0.0",
        &hash,
        "declarative",
        &["settings:own"],
        None,
    );
    let entry = repo.catalog_entry(
        "acme.fallback",
        "Fallback",
        "Fallback plugin",
        &["test"],
        false,
        "packages/fallback",
        vec![release_next, release_current],
    );
    repo.write_catalog(vec![entry]);
    service.refresh_catalog().await.unwrap();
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
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    let package = repo.dir.join("packages/linked");
    let mut manifest = declarative_manifest("linked", "1.0.0");
    manifest["contributes"]["skills"] = json!([
        { "name": "/linked-skill", "description": "Linked skill." }
    ]);
    write_package(&package, &manifest, Some("# Linked\n"));
    std::os::unix::fs::symlink("linked", repo.dir.join("packages/linked-link")).unwrap();
    repo.commit("add linked plugin and symlink");
    let release = repo.release_entry(
        "packages/linked",
        "declarative",
        &["settings:own"],
        Some("Linked release"),
    );
    let entry = repo.catalog_entry(
        "acme.linked",
        "Linked",
        "Linked plugin",
        &["test"],
        false,
        "packages/linked-link",
        vec![release],
    );
    repo.write_catalog(vec![entry]);
    let service = service_with_catalog(&data_dir, &repo).await;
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
