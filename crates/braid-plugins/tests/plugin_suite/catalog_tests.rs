use crate::common;

use std::fs;

use braid_plugins::{
    PluginService, PluginServiceConfig, load_catalog_file, parse_strict_catalog_str,
    parse_tolerant_catalog_str, strict_catalog_to_protocol,
};
use braid_protocol::plugin::{
    PluginCatalogSourceKind, PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind,
};
use common::*;
use serde_json::{Value, json};

fn strict_catalog_value() -> Value {
    json!({
        "schema": "braid-catalog",
        "catalogVersion": 1,
        "name": "Strict Catalog",
        "owner": "acme",
        "plugins": [{
            "id": "acme.demo",
            "name": "Demo",
            "description": "Demo plugin",
            "categories": ["test"],
            "official": false,
            "source": {
                "kind": "git",
                "url": "https://github.com/example/plugins.git",
                "ref": "main",
                "path": "plugins/demo"
            },
            "releases": [{
                "version": "1.0.0",
                "contentHash": "a".repeat(64),
                "commit": "b".repeat(40),
                "execution": "declarative",
                "minimumBraid": "0.1.0",
                "changelog": "Release note",
                "capabilities": ["settings:own"]
            }],
            "license": "MIT",
            "repository": "https://github.com/example/plugins",
            "homepage": "https://example.com/demo"
        }]
    })
}

fn strict_parse(value: &Value) -> bool {
    let raw = serde_json::to_string(value).unwrap();
    parse_strict_catalog_str(&raw).is_ok()
}

fn strict_convert(value: &Value) -> Result<braid_protocol::plugin::PluginCatalog, String> {
    let raw = serde_json::to_string(value).unwrap();
    let strict = parse_strict_catalog_str(&raw).map_err(|error| error.to_string())?;
    strict_catalog_to_protocol(strict).map_err(|error| error.to_string())
}

#[test]
fn strict_catalog_parser_enforces_git_sources_pins_and_metadata() {
    let base = strict_catalog_value();
    let catalog = strict_convert(&base).expect("valid strict catalog");
    assert_eq!(catalog.catalog_version, 1);
    assert_eq!(catalog.plugins.len(), 1);
    let entry = &catalog.plugins[0];
    assert_eq!(entry.source.kind, PluginCatalogSourceKind::Git);
    assert_eq!(entry.source.git_ref, "main");
    assert_eq!(entry.license.as_deref(), Some("MIT"));
    assert_eq!(entry.releases[0].commit, "b".repeat(40));
    assert_eq!(entry.releases[0].content_hash, "a".repeat(64));

    // Unknown keys are rejected at every level.
    let mut root_unknown = base.clone();
    root_unknown["future"] = json!(true);
    assert!(!strict_parse(&root_unknown));
    let mut entry_unknown = base.clone();
    entry_unknown["plugins"][0]["future"] = json!(true);
    assert!(!strict_parse(&entry_unknown));
    let mut release_unknown = base.clone();
    release_unknown["plugins"][0]["releases"][0]["future"] = json!(true);
    assert!(!strict_parse(&release_unknown));

    // catalogVersion must be 1.
    let mut wrong_version = base.clone();
    wrong_version["catalogVersion"] = json!(2);
    let error = strict_convert(&wrong_version).unwrap_err();
    assert!(error.contains("catalogVersion"), "{error}");

    // Only git catalog sources are supported.
    for kind in ["local-path", "archive", "catalog"] {
        let mut value = base.clone();
        value["plugins"][0]["source"]["kind"] = json!(kind);
        let error = strict_convert(&value).unwrap_err();
        assert!(error.contains("git"), "kind {kind}: {error}");
    }

    // Source requires url, non-empty ref and safe path.
    let mut empty_url = base.clone();
    empty_url["plugins"][0]["source"]["url"] = json!("");
    assert!(strict_convert(&empty_url).is_err());
    let mut empty_ref = base.clone();
    empty_ref["plugins"][0]["source"]["ref"] = json!("");
    assert!(strict_convert(&empty_ref).is_err());
    let mut missing_ref = base.clone();
    missing_ref["plugins"][0]["source"]
        .as_object_mut()
        .unwrap()
        .remove("ref");
    assert!(!strict_parse(&missing_ref));
    for path in ["../escape", "/absolute", "plugins\\demo", "plugins/../demo"] {
        let mut value = base.clone();
        value["plugins"][0]["source"]["path"] = json!(path);
        assert!(strict_convert(&value).is_err(), "path {path} must fail");
    }
    let mut root_path = base.clone();
    root_path["plugins"][0]["source"]["path"] = json!("");
    assert!(strict_convert(&root_path).is_ok());

    // Releases require full commit and 64-char content hash and closed spellings.
    let mut short_commit = base.clone();
    short_commit["plugins"][0]["releases"][0]["commit"] = json!("b".repeat(39));
    assert!(strict_convert(&short_commit).is_err());
    let mut short_hash = base.clone();
    short_hash["plugins"][0]["releases"][0]["contentHash"] = json!("a".repeat(63));
    assert!(strict_convert(&short_hash).is_err());
    let mut missing_commit = base.clone();
    missing_commit["plugins"][0]["releases"][0]
        .as_object_mut()
        .unwrap()
        .remove("commit");
    assert!(!strict_parse(&missing_commit));
    let mut bad_execution = base.clone();
    bad_execution["plugins"][0]["releases"][0]["execution"] = json!("wasm");
    assert!(strict_convert(&bad_execution).is_err());
    let mut bad_capability = base.clone();
    bad_capability["plugins"][0]["releases"][0]["capabilities"] = json!(["clipboard:write"]);
    assert!(strict_convert(&bad_capability).is_err());
    let mut empty_minimum = base.clone();
    empty_minimum["plugins"][0]["releases"][0]["minimumBraid"] = json!("");
    assert!(strict_convert(&empty_minimum).is_err());
    let mut no_releases = base.clone();
    no_releases["plugins"][0]["releases"] = json!([]);
    assert!(strict_convert(&no_releases).is_err());

    // Duplicate entry ids are rejected by the strict parser.
    let mut duplicate = base.clone();
    let mut second = base["plugins"][0].clone();
    second["id"] = json!("acme.other");
    let mut first = base["plugins"][0].clone();
    first["id"] = json!("acme.demo");
    duplicate["plugins"] = json!([first, second]);
    duplicate["plugins"][1]["id"] = json!("acme.demo");
    assert!(strict_convert(&duplicate).is_err());

    // Metadata URLs must be https.
    let mut http_repo = base.clone();
    http_repo["plugins"][0]["repository"] = json!("http://github.com/example/plugins");
    assert!(strict_convert(&http_repo).is_err());
    let mut http_home = base.clone();
    http_home["plugins"][0]["homepage"] = json!("http://example.com/demo");
    assert!(strict_convert(&http_home).is_err());
    let mut empty_license = base.clone();
    empty_license["plugins"][0]["license"] = json!("  ");
    assert!(strict_convert(&empty_license).is_err());
}

#[test]
fn tolerant_catalog_parser_skips_invalid_entries_and_keeps_first_duplicate() {
    let mut value = strict_catalog_value();
    value["unknown_root"] = json!({ "anything": true });
    value["plugins"][0]["unknown_entry"] = json!("ignored");
    value["plugins"][0]["source"]["unknown_source"] = json!(true);
    value["plugins"][0]["releases"][0]["unknown_release"] = json!(true);

    let first_entry = value["plugins"][0].clone();
    let mut invalid_entry = first_entry.clone();
    invalid_entry["id"] = json!("acme.invalid");
    invalid_entry["source"]["kind"] = json!("local-path");
    let mut duplicate_entry = first_entry.clone();
    duplicate_entry["id"] = json!("acme.demo");
    duplicate_entry["name"] = json!("Second Duplicate");
    let mut mixed_releases = first_entry.clone();
    mixed_releases["id"] = json!("acme.mixed");
    let mut bad_release = mixed_releases["releases"][0].clone();
    bad_release["contentHash"] = json!("short");
    let good_release = mixed_releases["releases"][0].clone();
    mixed_releases["releases"] = json!([bad_release, good_release]);
    value["plugins"] = json!([first_entry, invalid_entry, duplicate_entry, mixed_releases]);

    let raw = serde_json::to_string(&value).unwrap();
    let catalog = parse_tolerant_catalog_str(&raw).expect("tolerant catalog parses");
    assert_eq!(catalog.plugins.len(), 2);
    assert_eq!(catalog.plugins[0].id, "acme.demo");
    assert_eq!(catalog.plugins[0].name, "Demo");
    assert_eq!(catalog.plugins[1].id, "acme.mixed");
    assert_eq!(catalog.plugins[1].releases.len(), 1);

    // The top-level identity must still be valid.
    let mut bad_schema = strict_catalog_value();
    bad_schema["schema"] = json!("other");
    assert!(parse_tolerant_catalog_str(&serde_json::to_string(&bad_schema).unwrap()).is_err());
    let mut bad_version = strict_catalog_value();
    bad_version["catalogVersion"] = json!(3);
    assert!(parse_tolerant_catalog_str(&serde_json::to_string(&bad_version).unwrap()).is_err());
    let mut missing_version = strict_catalog_value();
    missing_version
        .as_object_mut()
        .unwrap()
        .remove("catalogVersion");
    assert!(parse_tolerant_catalog_str(&serde_json::to_string(&missing_version).unwrap()).is_err());
    let mut empty_owner = strict_catalog_value();
    empty_owner["owner"] = json!(" ");
    assert!(parse_tolerant_catalog_str(&serde_json::to_string(&empty_owner).unwrap()).is_err());
    let mut missing_name = strict_catalog_value();
    missing_name.as_object_mut().unwrap().remove("name");
    assert!(parse_tolerant_catalog_str(&serde_json::to_string(&missing_name).unwrap()).is_err());
}

#[tokio::test]
async fn git_catalog_refresh_caches_snapshot_and_manual_refresh_updates_commit() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    repo.write_plugin(
        "plugins/demo",
        &declarative_manifest("demo", "1.0.0"),
        &[("README.md", "# Demo\n")],
    );
    repo.commit("add demo");
    let release = repo.release_entry(
        "plugins/demo",
        "declarative",
        &["settings:own"],
        Some("First release"),
    );
    let entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "plugins/demo",
        vec![release],
    );
    repo.write_catalog(vec![entry]);
    let first_commit = repo.head();

    let service = repo.service(&data_dir).await;
    let listed = service.list_plugins().await.unwrap();
    assert_eq!(listed.catalog_sources, vec![repo.url.clone()]);
    let status = listed.catalog_status.as_ref().expect("catalog status");
    assert_eq!(status.url, repo.url);
    assert_eq!(status.git_ref, "main");
    assert_eq!(status.commit.as_deref(), Some(first_commit.as_str()));
    assert!(status.cached);
    assert!(status.fetched_at.unwrap() > 0);
    assert_eq!(status.error, None);
    assert!(
        listed
            .plugins
            .iter()
            .any(|plugin| plugin.qualified_key == "acme.demo")
    );
    let fetched_at = status.fetched_at.unwrap();

    let snapshot_path = data_dir.join("plugin-catalog").join("snapshot.json");
    assert!(snapshot_path.is_file());
    let snapshot: Value =
        serde_json::from_str(&fs::read_to_string(&snapshot_path).unwrap()).unwrap();
    assert_eq!(snapshot["schema_version"], json!(1));
    assert_eq!(snapshot["commit"], json!(first_commit));
    assert_eq!(snapshot["url"], json!(repo.url));
    assert!(snapshot["entries"]["acme.demo"]["readme"].is_string());

    // A fresh snapshot is reused without contacting Git; a manual refresh picks the new commit.
    let mut entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Updated description",
        &["test"],
        false,
        "plugins/demo",
        vec![repo.release_entry(
            "plugins/demo",
            "declarative",
            &["settings:own"],
            Some("First release"),
        )],
    );
    entry["description"] = json!("Updated description");
    repo.write_catalog(vec![entry]);
    let second_commit = repo.head();
    let listed = service.list_plugins().await.unwrap();
    let status = listed.catalog_status.as_ref().unwrap();
    assert_eq!(
        status.commit.as_deref(),
        Some(first_commit.as_str()),
        "fresh snapshot must not be refreshed automatically"
    );
    assert_eq!(status.fetched_at, Some(fetched_at));

    service.refresh_catalog().await.unwrap();
    let listed = service.list_plugins().await.unwrap();
    let status = listed.catalog_status.as_ref().unwrap();
    assert_eq!(status.commit.as_deref(), Some(second_commit.as_str()));
    assert!(status.fetched_at.unwrap() >= fetched_at);
    assert_eq!(status.error, None);
    assert_eq!(
        listed
            .plugins
            .iter()
            .find(|plugin| plugin.qualified_key == "acme.demo")
            .unwrap()
            .description,
        "Updated description"
    );

    // A fresh service instance loads the persisted snapshot without contacting Git.
    drop(service);
    let hidden_repo = repo.dir.with_extension("hidden");
    fs::rename(&repo.dir, &hidden_repo).unwrap();
    let cached = PluginService::prepare(repo.config(&data_dir))
        .await
        .expect("prepare loads snapshot cache");
    let listed = cached.list_plugins().await.unwrap();
    let status = listed.catalog_status.as_ref().unwrap();
    assert!(status.cached);
    assert_eq!(status.commit.as_deref(), Some(second_commit.as_str()));
    assert_eq!(status.error, None);
    assert!(
        listed
            .plugins
            .iter()
            .any(|plugin| plugin.qualified_key == "acme.demo")
    );
    fs::rename(&hidden_repo, &repo.dir).unwrap();
}

#[tokio::test]
async fn catalog_refresh_failure_keeps_previous_snapshot_and_records_error() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    repo.write_plugin(
        "plugins/demo",
        &declarative_manifest("demo", "1.0.0"),
        &[("README.md", "# Demo\n")],
    );
    repo.commit("add demo");
    let release = repo.release_entry(
        "plugins/demo",
        "declarative",
        &["settings:own"],
        Some("First release"),
    );
    let entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "plugins/demo",
        vec![release],
    );
    repo.write_catalog(vec![entry]);
    let first_commit = repo.head();
    let service = repo.service(&data_dir).await;
    let listed = service.list_plugins().await.unwrap();
    assert_eq!(
        listed.catalog_status.as_ref().unwrap().commit.as_deref(),
        Some(first_commit.as_str())
    );

    // Break the remote and refresh: the old snapshot and cached list remain, error is recorded.
    let hidden_repo = repo.dir.with_extension("hidden");
    fs::rename(&repo.dir, &hidden_repo).unwrap();
    assert!(service.refresh_catalog().await.is_err());
    let listed = service.list_plugins().await.unwrap();
    let status = listed.catalog_status.as_ref().unwrap();
    assert_eq!(status.commit.as_deref(), Some(first_commit.as_str()));
    assert!(status.cached);
    assert!(status.error.is_some(), "{status:?}");
    assert!(
        listed
            .plugins
            .iter()
            .any(|plugin| plugin.qualified_key == "acme.demo")
    );

    // Restore the remote, publish a new commit and refresh: the error clears.
    fs::rename(&hidden_repo, &repo.dir).unwrap();
    let mut entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Second description",
        &["test"],
        false,
        "plugins/demo",
        vec![repo.release_entry(
            "plugins/demo",
            "declarative",
            &["settings:own"],
            Some("First release"),
        )],
    );
    entry["description"] = json!("Second description");
    repo.write_catalog(vec![entry]);
    let second_commit = repo.head();
    service.refresh_catalog().await.unwrap();
    let listed = service.list_plugins().await.unwrap();
    let status = listed.catalog_status.as_ref().unwrap();
    assert_eq!(status.commit.as_deref(), Some(second_commit.as_str()));
    assert_eq!(status.error, None);
}

#[tokio::test]
async fn pinned_commit_install_rejects_content_hash_mismatch() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    repo.write_plugin(
        "plugins/demo",
        &declarative_manifest("demo", "1.0.0"),
        &[("README.md", "# Demo\n")],
    );
    repo.commit("add demo");
    let mut release = repo.release_entry(
        "plugins/demo",
        "declarative",
        &["settings:own"],
        Some("First release"),
    );
    release["contentHash"] = json!("0".repeat(64));
    let entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "plugins/demo",
        vec![release],
    );
    repo.write_catalog(vec![entry]);
    let service = repo.service(&data_dir).await;
    let error = service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "acme.demo".into(),
            },
            approve_access_growth: true,
            expected_catalog_commit: None,
        })
        .await
        .expect_err("content hash mismatch must be rejected");
    assert_eq!(error.category(), "validation");
    assert!(error.to_string().contains("contentHash"), "{error}");
    assert!(
        !service.list_plugins().await.unwrap().plugins[0].installed,
        "rejected install must not mark the plugin installed"
    );
}

#[tokio::test]
async fn expected_catalog_commit_mismatch_is_rejected_for_install_and_update() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    repo.write_plugin(
        "plugins/demo",
        &declarative_manifest("demo", "1.0.0"),
        &[("README.md", "# Demo\n")],
    );
    repo.commit("add demo");
    let first_release = repo.release_entry(
        "plugins/demo",
        "declarative",
        &["settings:own"],
        Some("First release"),
    );
    let entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "plugins/demo",
        vec![first_release.clone()],
    );
    repo.write_catalog(vec![entry]);
    let first_catalog_commit = repo.head();
    let service = repo.service(&data_dir).await;

    let stale_expected = "f".repeat(40);
    let error = service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "acme.demo".into(),
            },
            approve_access_growth: true,
            expected_catalog_commit: Some(stale_expected.clone()),
        })
        .await
        .expect_err("stale catalog commit must be rejected");
    assert_eq!(error.category(), "invalid_state");
    assert_eq!(
        error.to_string(),
        "invalid plugin state: catalog changed after review; refresh and review again"
    );

    service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::Catalog,
                location: "acme.demo".into(),
            },
            approve_access_growth: true,
            expected_catalog_commit: Some(first_catalog_commit.clone()),
        })
        .await
        .expect("matching catalog commit installs");

    // Publish 1.1.0 and refresh the snapshot.
    repo.write_plugin(
        "plugins/demo",
        &declarative_manifest("demo", "1.1.0"),
        &[("README.md", "# Demo two\n")],
    );
    repo.commit("add demo 1.1.0");
    let second_release = repo.release_entry(
        "plugins/demo",
        "declarative",
        &["settings:own"],
        Some("Second release"),
    );
    let entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Demo plugin",
        &["test"],
        false,
        "plugins/demo",
        vec![second_release, first_release],
    );
    repo.write_catalog(vec![entry]);
    let second_catalog_commit = repo.head();
    service.refresh_catalog().await.unwrap();

    let error = service
        .update("acme.demo", false, Some(&first_catalog_commit))
        .await
        .expect_err("stale update expectation must be rejected");
    assert_eq!(error.category(), "invalid_state");
    assert_eq!(
        error.to_string(),
        "invalid plugin state: catalog changed after review; refresh and review again"
    );

    let updated = service
        .update("acme.demo", false, Some(&second_catalog_commit))
        .await
        .expect("matching update expectation succeeds")
        .plugin
        .unwrap();
    assert_eq!(updated.version, "1.1.0");
}

#[tokio::test]
async fn stale_catalog_refreshes_on_list_and_failure_keeps_cached_data() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let repo = PluginRepo::new(&temp.path().join("catalog-repo"));
    repo.write_plugin(
        "plugins/demo",
        &declarative_manifest("demo", "1.0.0"),
        &[("README.md", "# Demo\n")],
    );
    repo.commit("add demo");
    let release = repo.release_entry(
        "plugins/demo",
        "declarative",
        &["settings:own"],
        Some("First release"),
    );
    let entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "First description",
        &["test"],
        false,
        "plugins/demo",
        vec![release],
    );
    repo.write_catalog(vec![entry]);
    let first_commit = repo.head();
    let service = repo.service(&data_dir).await;
    let listed = service.list_plugins().await.unwrap();
    assert_eq!(
        listed.catalog_status.as_ref().unwrap().commit.as_deref(),
        Some(first_commit.as_str())
    );
    drop(service);

    // Backdate the persisted snapshot so the next list treats it as stale.
    let snapshot_path = data_dir.join("plugin-catalog").join("snapshot.json");
    let mut snapshot: Value =
        serde_json::from_str(&fs::read_to_string(&snapshot_path).unwrap()).unwrap();
    snapshot["fetched_at"] = json!(1);
    fs::write(
        &snapshot_path,
        serde_json::to_string_pretty(&snapshot).unwrap(),
    )
    .unwrap();

    // Stale refresh succeeds and advances to the new catalog commit.
    let mut entry = repo.catalog_entry(
        "acme.demo",
        "Demo",
        "Second description",
        &["test"],
        false,
        "plugins/demo",
        vec![repo.release_entry(
            "plugins/demo",
            "declarative",
            &["settings:own"],
            Some("First release"),
        )],
    );
    entry["description"] = json!("Second description");
    repo.write_catalog(vec![entry]);
    let second_commit = repo.head();
    let stale = PluginService::prepare(repo.config(&data_dir))
        .await
        .unwrap();
    let listed = stale.list_plugins().await.unwrap();
    let status = listed.catalog_status.as_ref().unwrap();
    assert_eq!(status.commit.as_deref(), Some(second_commit.as_str()));
    assert!(status.fetched_at.unwrap() > 1);
    assert_eq!(status.error, None);
    assert_eq!(
        listed
            .plugins
            .iter()
            .find(|plugin| plugin.qualified_key == "acme.demo")
            .unwrap()
            .description,
        "Second description"
    );
    drop(stale);

    // Backdate again and break the remote: the list still succeeds with cached data and an error.
    let mut snapshot: Value =
        serde_json::from_str(&fs::read_to_string(&snapshot_path).unwrap()).unwrap();
    snapshot["fetched_at"] = json!(1);
    fs::write(
        &snapshot_path,
        serde_json::to_string_pretty(&snapshot).unwrap(),
    )
    .unwrap();
    let hidden_repo = repo.dir.with_extension("hidden");
    fs::rename(&repo.dir, &hidden_repo).unwrap();
    let stale = PluginService::prepare(repo.config(&data_dir))
        .await
        .unwrap();
    let listed = stale.list_plugins().await.unwrap();
    let status = listed.catalog_status.as_ref().unwrap();
    assert!(status.cached);
    assert!(status.error.is_some(), "{status:?}");
    assert!(
        listed
            .plugins
            .iter()
            .any(|plugin| plugin.qualified_key == "acme.demo")
    );
    fs::rename(&hidden_repo, &repo.dir).unwrap();
}

#[tokio::test]
async fn bootstrap_refresh_failure_continues_start_with_recorded_error() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let missing_repo = temp.path().join("missing-catalog-repo");
    let url = missing_repo.to_string_lossy().to_string();
    let config = PluginServiceConfig::new(&data_dir)
        .with_catalog_source(url.clone(), "main")
        .with_bootstrap_official(true);
    let service = PluginService::new(config)
        .await
        .expect("bootstrap refresh failure must not fail startup");
    let listed = service.list_plugins().await.unwrap();
    assert!(listed.plugins.is_empty());
    assert_eq!(listed.catalog_sources, vec![url.clone()]);
    let status = listed.catalog_status.as_ref().expect("catalog status");
    assert_eq!(status.url, url);
    assert!(!status.cached);
    assert!(status.error.is_some(), "{status:?}");
}

#[test]
fn user_added_catalog_files_validate_strictly() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("braid-catalog.json");
    fs::write(
        &path,
        serde_json::to_string_pretty(&strict_catalog_value()).unwrap(),
    )
    .unwrap();
    let catalog = load_catalog_file(&path).expect("strict catalog file loads");
    assert_eq!(catalog.plugins[0].id, "acme.demo");
    let report = braid_plugins::validate_catalog_file(&path);
    assert!(report.valid, "{:?}", report.checks);
}
