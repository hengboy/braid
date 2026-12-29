use crate::common;

use std::time::Instant;

use braid_plugins::{hash_plugin_tree, validate_plugin_directory};
use braid_protocol::plugin::{PluginInstallRequest, PluginInstallSource, PluginInstallSourceKind};
use common::*;

#[tokio::test]
async fn performance_smoke_hash_validate_and_hot_reconcile_latency() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let source = temp.path().join("perf-plugin");
    let manifest = declarative_manifest("perf", "1.0.0");
    let mut files = Vec::new();
    let payloads: Vec<(String, String)> = (0..250)
        .map(|index| {
            (
                format!("assets/item-{index}.txt"),
                format!("payload-{index}-{}", "x".repeat(512)),
            )
        })
        .collect();
    for (path, content) in &payloads {
        files.push((path.as_str(), content.as_str()));
    }
    files.push(("README.md", "# Perf fixture\n"));
    write_plugin(&source, &manifest, &files);

    let hash_started = Instant::now();
    let hash = hash_plugin_tree(&source).unwrap();
    let hash_ms = hash_started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(hash.len(), 64);

    let validate_started = Instant::now();
    let report = validate_plugin_directory(&source);
    let validate_ms = validate_started.elapsed().as_secs_f64() * 1000.0;
    assert!(report.valid, "{:?}", report.checks);

    let service = test_service(&data_dir).await;
    let install_started = Instant::now();
    let installed = service
        .install(PluginInstallRequest {
            source: PluginInstallSource {
                kind: PluginInstallSourceKind::LocalPath,
                location: source.to_string_lossy().to_string(),
            },
            approve_access_growth: true,
            expected_catalog_commit: None,
        })
        .await
        .unwrap();
    let install_reconcile_ms = install_started.elapsed().as_secs_f64() * 1000.0;
    assert!(installed.revision >= 1);

    let disable_started = Instant::now();
    service.disable("acme.perf").await.unwrap();
    let disable_reconcile_ms = disable_started.elapsed().as_secs_f64() * 1000.0;

    let enable_started = Instant::now();
    service.enable("acme.perf").await.unwrap();
    let enable_reconcile_ms = enable_started.elapsed().as_secs_f64() * 1000.0;

    let list_started = Instant::now();
    let listed = service.list_plugins().await.unwrap();
    let list_ms = list_started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(listed.plugins.len(), 1);

    eprintln!(
        "measurement: tree_hash_ms={hash_ms:.3} validate_ms={validate_ms:.3} install_reconcile_ms={install_reconcile_ms:.3} disable_reconcile_ms={disable_reconcile_ms:.3} enable_reconcile_ms={enable_reconcile_ms:.3} list_ms={list_ms:.3}"
    );

    assert!(hash_ms < 500.0, "tree hash too slow: {hash_ms}ms");
    assert!(validate_ms < 500.0, "validation too slow: {validate_ms}ms");
    assert!(
        install_reconcile_ms < 1500.0,
        "install+reconcile too slow: {install_reconcile_ms}ms"
    );
    assert!(
        disable_reconcile_ms < 500.0,
        "disable reconcile too slow: {disable_reconcile_ms}ms"
    );
    assert!(
        enable_reconcile_ms < 500.0,
        "enable reconcile too slow: {enable_reconcile_ms}ms"
    );
    assert!(list_ms < 500.0, "list too slow: {list_ms}ms");
}
