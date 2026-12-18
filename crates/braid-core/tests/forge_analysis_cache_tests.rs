//! Persistence coverage for cached forge analysis rows.

use std::time::Duration;

use braid_core::storage::{ForgeAnalysisRecord, Storage, StorageConfig};

async fn open_storage(dir: &std::path::Path) -> Storage {
    Storage::open(StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens")
}

#[tokio::test]
async fn forge_analysis_cache_round_trips_and_keeps_created_at_on_upsert() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).expect("project root");
    let storage = open_storage(dir.path()).await;
    let project = storage
        .create_project("Demo", root.to_str().expect("utf8"), "main")
        .await
        .expect("project");

    assert!(
        storage
            .get_forge_analysis(&project.project_id, "prereview", 7)
            .await
            .expect("cache read")
            .is_none()
    );

    let first = ForgeAnalysisRecord {
        project_id: project.project_id.clone(),
        kind: "prereview".to_owned(),
        number: 7,
        fingerprint: "fp-1".to_owned(),
        result_json: r#"{"risk":"low"}"#.to_owned(),
        provider_id: "local".to_owned(),
        created_at: 100,
        updated_at: 100,
    };
    storage
        .upsert_forge_analysis(&first)
        .await
        .expect("insert analysis");
    let stored = storage
        .get_forge_analysis(&project.project_id, "prereview", 7)
        .await
        .expect("cache read")
        .expect("row exists");
    assert_eq!(stored, first);

    let second = ForgeAnalysisRecord {
        fingerprint: "fp-2".to_owned(),
        result_json: r#"{"risk":"high"}"#.to_owned(),
        provider_id: "codex".to_owned(),
        created_at: 200,
        updated_at: 250,
        ..first.clone()
    };
    storage
        .upsert_forge_analysis(&second)
        .await
        .expect("replace analysis");
    let stored = storage
        .get_forge_analysis(&project.project_id, "prereview", 7)
        .await
        .expect("cache read")
        .expect("row exists");
    assert_eq!(stored.fingerprint, "fp-2");
    assert_eq!(stored.result_json, r#"{"risk":"high"}"#);
    assert_eq!(stored.provider_id, "codex");
    assert_eq!(stored.created_at, 100, "upsert keeps row creation time");
    assert_eq!(stored.updated_at, 250);

    storage
        .delete_project(&project.project_id)
        .await
        .expect("project delete");
    assert!(
        storage
            .get_forge_analysis(&project.project_id, "prereview", 7)
            .await
            .expect("cache read")
            .is_none(),
        "deleting a project removes its cached analyses"
    );
}
