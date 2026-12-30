//! Integration tests for generic persisted thread artifacts.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use braid_core::blob_store::BlobStore;
use braid_core::error::CoreError;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig, ThreadArtifactUpsert};
use braid_core::testing::MockRegistry;
use braid_protocol::agent_team::{ThreadArtifactKind, ThreadArtifactSource};
use braid_protocol::domain::{ServerEvent, WorkspaceKind};
use braid_protocol::error::ErrorCode;
use braid_protocol::rpc::{
    Command, CommandEnvelope, CommandResponse, CommandStatus, ThreadArtifactSaveDocumentParams,
    ThreadArtifactUpsertResult,
};

async fn open_storage(dir: &Path) -> Storage {
    Storage::open(StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage should open and run migrations")
}

async fn seed_project_and_threads(
    storage: &Storage,
    root_path: &str,
    thread_ids: &[&str],
) -> String {
    let project = storage
        .create_project("ArtifactsDemo", root_path, "main")
        .await
        .expect("project should be created");
    let workspace_id = storage
        .list_workspaces(&project.project_id)
        .await
        .expect("workspaces should be listed")
        .into_iter()
        .find(|workspace| matches!(workspace.kind, WorkspaceKind::Main))
        .map(|workspace| workspace.workspace_id)
        .expect("main workspace must exist");
    for thread_id in thread_ids {
        storage
            .execute_write(&format!(
                "INSERT INTO proj_threads \
                 (thread_id, project_id, workspace_id, title, status, provider, model, \
                  permission_mode, interaction_mode, updated_at) \
                 VALUES ('{thread_id}', '{}', '{workspace_id}', 'seed-{thread_id}', 'idle', \
                 'codex', 'gpt-5', 'supervised', 'normal', 100)",
                project.project_id
            ))
            .await
            .expect("thread row should be inserted");
    }
    workspace_id
}

#[tokio::test]
async fn thread_artifact_migration_creates_generic_table_and_indexes() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;

    let columns = storage
        .read_string_column(
            "SELECT name FROM pragma_table_info('proj_thread_artifacts') ORDER BY cid",
        )
        .await
        .expect("artifact columns should load");
    assert_eq!(
        columns,
        vec![
            "artifact_id".to_owned(),
            "thread_id".to_owned(),
            "path".to_owned(),
            "title".to_owned(),
            "kind".to_owned(),
            "source".to_owned(),
            "source_worker_id".to_owned(),
            "pinned".to_owned(),
            "created_at".to_owned(),
            "updated_at".to_owned(),
        ]
    );

    let indexes = storage
        .read_string_column(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND name IN ('idx_proj_thread_artifacts_thread_path', \
             'idx_proj_thread_artifacts_thread') ORDER BY name",
        )
        .await
        .expect("artifact indexes should load");
    assert_eq!(
        indexes,
        vec![
            "idx_proj_thread_artifacts_thread".to_owned(),
            "idx_proj_thread_artifacts_thread_path".to_owned(),
        ]
    );
}

#[tokio::test]
async fn thread_artifacts_upsert_by_path_explicit_id_pin_and_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    seed_project_and_threads(
        &storage,
        "/tmp/braid-thread-artifacts",
        &["t-art-1", "t-art-2"],
    )
    .await;

    let missing = storage
        .upsert_thread_artifact(
            "t-missing",
            &ThreadArtifactUpsert {
                artifact_id: None,
                path: "docs/spec.md",
                title: "Spec",
                kind: ThreadArtifactKind::Spec,
                source: ThreadArtifactSource::Workspace,
                source_worker_id: None,
                pinned: false,
            },
            10,
        )
        .await;
    assert!(matches!(missing, Err(CoreError::NotFound)));

    let empty_path = storage
        .upsert_thread_artifact(
            "t-art-1",
            &ThreadArtifactUpsert {
                artifact_id: None,
                path: "   ",
                title: "Spec",
                kind: ThreadArtifactKind::Spec,
                source: ThreadArtifactSource::Workspace,
                source_worker_id: None,
                pinned: false,
            },
            10,
        )
        .await;
    assert!(matches!(empty_path, Err(CoreError::InvalidInput(_))));

    let empty_title = storage
        .upsert_thread_artifact(
            "t-art-1",
            &ThreadArtifactUpsert {
                artifact_id: None,
                path: "docs/spec.md",
                title: " ",
                kind: ThreadArtifactKind::Spec,
                source: ThreadArtifactSource::Workspace,
                source_worker_id: None,
                pinned: false,
            },
            10,
        )
        .await;
    assert!(matches!(empty_title, Err(CoreError::InvalidInput(_))));

    let spec = storage
        .upsert_thread_artifact(
            "t-art-1",
            &ThreadArtifactUpsert {
                artifact_id: None,
                path: "docs/spec.md",
                title: "Spec",
                kind: ThreadArtifactKind::Spec,
                source: ThreadArtifactSource::Workspace,
                source_worker_id: None,
                pinned: true,
            },
            10,
        )
        .await
        .expect("spec artifact upsert should succeed");
    assert!(spec.artifact_id.starts_with("artifact-"));
    assert_eq!(spec.thread_id, "t-art-1");
    assert_eq!(spec.path, "docs/spec.md");
    assert_eq!(spec.title, "Spec");
    assert_eq!(spec.kind, ThreadArtifactKind::Spec);
    assert_eq!(spec.source, ThreadArtifactSource::Workspace);
    assert_eq!(spec.source_worker_id, None);
    assert!(spec.pinned);
    assert_eq!(spec.created_at, 10);
    assert_eq!(spec.updated_at, 10);

    // Upserting the same path updates the existing row instead of duplicating it.
    let updated = storage
        .upsert_thread_artifact(
            "t-art-1",
            &ThreadArtifactUpsert {
                artifact_id: None,
                path: "docs/spec.md",
                title: "Spec v2",
                kind: ThreadArtifactKind::Plan,
                source: ThreadArtifactSource::MainSession,
                source_worker_id: Some("worker-a"),
                pinned: false,
            },
            20,
        )
        .await
        .expect("same-path upsert should update");
    assert_eq!(updated.artifact_id, spec.artifact_id);
    assert_eq!(updated.title, "Spec v2");
    assert_eq!(updated.kind, ThreadArtifactKind::Plan);
    assert_eq!(updated.source, ThreadArtifactSource::MainSession);
    assert_eq!(updated.source_worker_id.as_deref(), Some("worker-a"));
    assert!(!updated.pinned);
    assert_eq!(updated.created_at, 10);
    assert_eq!(updated.updated_at, 20);
    assert_eq!(
        storage
            .list_thread_artifacts("t-art-1")
            .await
            .expect("list artifacts")
            .len(),
        1
    );

    // An explicit artifact_id creates a new row and can update it later.
    let explicit = storage
        .upsert_thread_artifact(
            "t-art-1",
            &ThreadArtifactUpsert {
                artifact_id: Some("artifact-explicit"),
                path: "reports/summary.md",
                title: "Summary",
                kind: ThreadArtifactKind::Report,
                source: ThreadArtifactSource::AgentWorker,
                source_worker_id: Some("worker-report"),
                pinned: true,
            },
            30,
        )
        .await
        .expect("explicit id upsert should create");
    assert_eq!(explicit.artifact_id, "artifact-explicit");
    assert_eq!(explicit.created_at, 30);
    let explicit_updated = storage
        .upsert_thread_artifact(
            "t-art-1",
            &ThreadArtifactUpsert {
                artifact_id: Some("artifact-explicit"),
                path: "reports/summary-v2.md",
                title: "Summary v2",
                kind: ThreadArtifactKind::Doc,
                source: ThreadArtifactSource::AgentWorker,
                source_worker_id: Some("worker-report-2"),
                pinned: true,
            },
            40,
        )
        .await
        .expect("explicit id upsert should update");
    assert_eq!(explicit_updated.artifact_id, "artifact-explicit");
    assert_eq!(explicit_updated.path, "reports/summary-v2.md");
    assert_eq!(explicit_updated.title, "Summary v2");
    assert_eq!(explicit_updated.kind, ThreadArtifactKind::Doc);
    assert_eq!(explicit_updated.created_at, 30);
    assert_eq!(explicit_updated.updated_at, 40);

    // Explicit id from another thread is rejected instead of hijacking the row.
    let hijack = storage
        .upsert_thread_artifact(
            "t-art-2",
            &ThreadArtifactUpsert {
                artifact_id: Some("artifact-explicit"),
                path: "reports/other.md",
                title: "Other",
                kind: ThreadArtifactKind::Doc,
                source: ThreadArtifactSource::MainSession,
                source_worker_id: None,
                pinned: false,
            },
            45,
        )
        .await;
    assert!(matches!(hijack, Err(CoreError::InvalidInput(_))));

    // Generic artifacts do not require an existing Agent Worker row.
    let standalone = storage
        .upsert_thread_artifact(
            "t-art-2",
            &ThreadArtifactUpsert {
                artifact_id: None,
                path: "notes/standalone.md",
                title: "Standalone",
                kind: ThreadArtifactKind::Doc,
                source: ThreadArtifactSource::AgentWorker,
                source_worker_id: Some("missing-worker"),
                pinned: false,
            },
            50,
        )
        .await
        .expect("standalone artifact should insert");
    assert_eq!(standalone.thread_id, "t-art-2");
    assert!(
        storage
            .list_thread_artifacts("t-art-1")
            .await
            .unwrap()
            .len()
            == 2
    );

    let listed = storage
        .list_thread_artifacts("t-art-1")
        .await
        .expect("list t-art-1");
    assert_eq!(
        listed
            .iter()
            .map(|artifact| artifact.artifact_id.as_str())
            .collect::<Vec<_>>(),
        vec![spec.artifact_id.as_str(), "artifact-explicit"]
    );

    let pinned = storage
        .list_pinned_thread_artifacts("t-art-1")
        .await
        .expect("list pinned");
    assert_eq!(
        pinned
            .iter()
            .map(|artifact| artifact.artifact_id.as_str())
            .collect::<Vec<_>>(),
        vec!["artifact-explicit"]
    );

    // Pin toggle only affects the owning thread.
    assert!(
        storage
            .set_thread_artifact_pinned("t-art-2", &spec.artifact_id, true, 60)
            .await
            .expect("wrong thread pin")
            .is_none()
    );
    let pinned_spec = storage
        .set_thread_artifact_pinned("t-art-1", &spec.artifact_id, true, 60)
        .await
        .expect("pin artifact")
        .expect("artifact exists");
    assert!(pinned_spec.pinned);
    assert_eq!(pinned_spec.updated_at, 60);
    assert_eq!(
        storage
            .list_pinned_thread_artifacts("t-art-1")
            .await
            .expect("list pinned after pin")
            .len(),
        2
    );
    let unpinned = storage
        .set_thread_artifact_pinned("t-art-1", &spec.artifact_id, false, 70)
        .await
        .expect("unpin artifact")
        .expect("artifact exists");
    assert!(!unpinned.pinned);
    assert_eq!(unpinned.updated_at, 70);

    assert!(
        !storage
            .delete_thread_artifact("t-art-2", &spec.artifact_id)
            .await
            .expect("wrong thread delete")
    );
    assert!(
        storage
            .delete_thread_artifact("t-art-1", &spec.artifact_id)
            .await
            .expect("delete artifact")
    );
    assert!(
        !storage
            .delete_thread_artifact("t-art-1", &spec.artifact_id)
            .await
            .expect("second delete")
    );
    assert!(
        storage
            .get_thread_artifact(&spec.artifact_id)
            .await
            .expect("get deleted artifact")
            .is_none()
    );

    // Deleting a thread cascades its artifacts and leaves sibling threads untouched.
    storage
        .delete_thread("t-art-1")
        .await
        .expect("delete thread");
    assert!(
        storage
            .list_thread_artifacts("t-art-1")
            .await
            .expect("list deleted thread artifacts")
            .is_empty()
    );
    assert_eq!(
        storage
            .list_thread_artifacts("t-art-2")
            .await
            .expect("list sibling artifacts")
            .len(),
        1
    );
}

async fn spawn_runtime(storage: &Storage, dir: &Path) -> RuntimeHandle {
    let registry: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(Vec::new()));
    let blobs = BlobStore::new(dir.join("blobs"));
    Runtime::spawn(storage.clone(), registry, blobs, RuntimeConfig::default())
        .await
        .expect("runtime should spawn")
}

async fn submit_command(handle: &RuntimeHandle, id: &str, command: Command) -> CommandResponse {
    handle
        .submit(CommandEnvelope {
            command_id: id.to_owned(),
            command,
        })
        .await
        .expect("runtime should answer")
}

fn save_document_command(thread_id: &str, turn_id: &str, title: &str, markdown: &str) -> Command {
    Command::ThreadArtifactSaveDocument(ThreadArtifactSaveDocumentParams {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        title: title.to_owned(),
        kind: ThreadArtifactKind::Doc,
        markdown: markdown.to_owned(),
    })
}

#[tokio::test]
async fn card_document_save_writes_temp_file_preserves_pin_and_cleans_on_delete() {
    let temp = tempfile::tempdir().expect("tempdir should exist");
    let storage = open_storage(temp.path()).await;
    seed_project_and_threads(
        &storage,
        "/tmp/braid-card-documents",
        &["t-doc-1", "t-doc-2"],
    )
    .await;
    let handle = spawn_runtime(&storage, temp.path()).await;
    let mut events = handle.events();

    let response = submit_command(
        &handle,
        "save-card-1",
        save_document_command("t-doc-1", "turn-1", "Card", "# Card\n\nBody"),
    )
    .await;
    assert_eq!(response.status, CommandStatus::Accepted);
    let result: ThreadArtifactUpsertResult =
        serde_json::from_value(response.data).expect("save result");
    let artifact = result.artifact;
    let expected_path = temp
        .path()
        .join("session-documents")
        .join("t-doc-1")
        .join("turn-1.md");
    assert_eq!(artifact.path, expected_path.to_string_lossy());
    assert_eq!(artifact.thread_id, "t-doc-1");
    assert_eq!(artifact.title, "Card");
    assert_eq!(artifact.kind, ThreadArtifactKind::Doc);
    assert_eq!(artifact.source, ThreadArtifactSource::CardDocument);
    assert_eq!(artifact.source_worker_id, None);
    assert!(!artifact.pinned);
    assert_eq!(
        std::fs::read_to_string(&expected_path).expect("temp document should exist"),
        "# Card\n\nBody"
    );

    let mut saw_update = false;
    for _ in 0..10 {
        let Ok(Ok(envelope)) = tokio::time::timeout(Duration::from_secs(2), events.recv()).await
        else {
            break;
        };
        if let ServerEvent::ThreadArtifactUpdated { artifact: emitted } = &envelope.event
            && emitted.artifact_id == artifact.artifact_id
        {
            saw_update = true;
            break;
        }
    }
    assert!(
        saw_update,
        "saving a card must emit thread_artifact_updated"
    );

    let pinned = storage
        .set_thread_artifact_pinned("t-doc-1", &artifact.artifact_id, true, 5)
        .await
        .expect("pin artifact")
        .expect("artifact exists");
    assert!(pinned.pinned);

    let repeated = submit_command(
        &handle,
        "save-card-2",
        save_document_command("t-doc-1", "turn-1", "Card v2", "# Card v2"),
    )
    .await;
    assert_eq!(repeated.status, CommandStatus::Accepted);
    let repeated: ThreadArtifactUpsertResult =
        serde_json::from_value(repeated.data).expect("repeated save result");
    assert_eq!(repeated.artifact.artifact_id, artifact.artifact_id);
    assert_eq!(repeated.artifact.title, "Card v2");
    assert!(
        repeated.artifact.pinned,
        "repeated save must preserve pinned"
    );
    assert_eq!(
        std::fs::read_to_string(&expected_path).expect("temp document should exist"),
        "# Card v2"
    );
    assert_eq!(
        storage
            .list_thread_artifacts("t-doc-1")
            .await
            .expect("list artifacts")
            .len(),
        1,
        "repeated save must reuse the artifact row"
    );

    for (index, turn_id) in ["", "../escape", "turn/1", "turn\\1", "turn id", ".."]
        .into_iter()
        .enumerate()
    {
        let rejected = submit_command(
            &handle,
            &format!("save-invalid-{index}"),
            save_document_command("t-doc-1", turn_id, "Card", "# Card"),
        )
        .await;
        assert_eq!(rejected.status, CommandStatus::Rejected, "turn `{turn_id}`");
        assert_eq!(
            rejected.error.expect("rejection error").code,
            ErrorCode::InvalidRequest,
            "turn `{turn_id}`"
        );
    }
    let missing = submit_command(
        &handle,
        "save-missing-thread",
        save_document_command("t-missing", "turn-1", "Card", "# Card"),
    )
    .await;
    assert_eq!(missing.status, CommandStatus::Rejected);
    assert_eq!(
        missing.error.expect("missing error").code,
        ErrorCode::NotFound
    );

    let sibling = submit_command(
        &handle,
        "save-card-sibling",
        save_document_command("t-doc-2", "turn-1", "Sibling", "# Sibling"),
    )
    .await;
    assert_eq!(sibling.status, CommandStatus::Accepted);

    let deleted = submit_command(
        &handle,
        "delete-doc-thread",
        Command::ThreadDelete {
            thread_id: "t-doc-1".to_owned(),
        },
    )
    .await;
    assert_eq!(deleted.status, CommandStatus::Accepted);
    assert!(!temp.path().join("session-documents/t-doc-1").exists());
    assert!(temp.path().join("session-documents/t-doc-2").exists());

    let project_id = storage
        .list_projects()
        .await
        .expect("list projects")
        .into_iter()
        .next()
        .expect("seeded project")
        .project_id;
    let project_deleted = submit_command(
        &handle,
        "delete-doc-project",
        Command::ProjectDelete {
            project_id: project_id.clone(),
        },
    )
    .await;
    assert_eq!(project_deleted.status, CommandStatus::Accepted);
    assert!(!temp.path().join("session-documents/t-doc-2").exists());
}
